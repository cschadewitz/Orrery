/** What the dashboard's reads show each principal: counts, rows, hidden children, pages, cursors, the read limit. */
import { everyFeature } from "../features.mjs";
import { credentialsOf, withWorkflows } from "./wire-auth.mjs";
import { pageOf } from "./wire-dashboard-browser.mjs";

export const about = "the dashboard's reads by principal: parts forbidden, hidden children, cursors and the read limit";
export const env = everyFeature;

export const prepare = (workspace) => withWorkflows(workspace);

/**
 * An answer without what the machine measured of itself: a busy one leaves some of it out. Which of it there
 * is to be is what `dashboard` asks.
 */
const calm = (answer) => {
  const { result } = answer;
  const state = result?.data?.host?.state;
  if (state === undefined || state === "forbidden") return answer;
  return { ...answer, result: { ...result, revision: "with the machine", data: { ...result.data, host: "measured" } } };
};

export async function session({ start }) {
  let daemon = await start({ args: ["--dashboard"] });
  const { issue } = credentialsOf(daemon, env);
  const { record } = daemon;
  const client = (workflows = "*") => ({ preset: "client", scope: { workflows, runs: "owned" } });
  const people = {};
  for (const [name, options] of Object.entries({
    owner: { preset: "owner" },
    viewer: { preset: "viewer" },
    alice: client(),
    bob: client(),
    narrow: client(["wire-parent"]),
    reader: { permissions: ["runs.read"], scope: { workflows: "*", runs: "all" } },
    host: { permissions: ["host.telemetry.read"], scope: { workflows: "*", runs: "owned" } },
  }))
    people[name] = (await issue(name, options)).token;
  const as = async (name, method, params = {}) =>
    record(`${name}: ${method} ${JSON.stringify(params)}`, calm(await quiet(name, method, params)));
  const begin = async (name, workflowId) => {
    const { runId } = await daemon.must("runs.start", { workflowId }, { as: people[name] });
    const child = workflowId === "wire-parent";
    const place = child ? await daemon.until("runs.list", { parentRunId: runId }, ({ runs }) => runs.length > 0) : 0;
    const waits = child ? place.result.runs[0].id : runId;
    const { result } = await daemon.until("inputs.list", { runId: waits }, ({ inputs }) => inputs.length > 0);
    return { runId, waits, requestId: result.inputs[0].id };
  };
  const alices = await begin("alice", "wire-gate");
  const family = await begin("alice", "wire-parent");
  const narrow = await begin("narrow", "wire-parent");
  const bobs = await begin("bob", "wire-gate");
  await daemon.must("runs.cancel", { runId: bobs.runId }, { as: people.bob });
  await daemon.until("runs.get", { runId: bobs.runId }, ({ run }) => run.status === "cancelled");

  const names = Object.keys(people);
  const runs = { "alice's": alices.runId, "a family": family.runId, "its child": family.waits };
  Object.assign(runs, {
    "narrow's": narrow.runId,
    "narrow's child": narrow.waits,
    "bob's": bobs.runId,
    no: "run_none",
  });
  for (const name of names) {
    for (const [method, params] of [
      ["dashboard.session", {}],
      ["dashboard.overview", {}],
      ["dashboard.runs", {}],
      ["dashboard.runs", { status: ["waiting", "cancelled"], limit: 1 }],
      ["dashboard.attention", {}],
      ["dashboard.agents", {}],
    ])
      record(`${name}: ${method} ${JSON.stringify(params)}`, calm(await quiet(name, method, params)));
    for (const [whose, runId] of Object.entries(runs))
      record(`${name}: dashboard.run, ${whose} run`, await quiet(name, "dashboard.run", { runId }));
  }
  async function quiet(name, method, params, of = daemon) {
    return of.call(method, params, { as: people[name], quiet: true });
  }

  // As a page asks, for one whose children are hidden: the same, and no more.
  const page = pageOf(daemon);
  const cookie = await page.signIn("narrow signs in", people.narrow);
  for (const [method, params] of [
    ["dashboard.run", { runId: narrow.runId }],
    ["dashboard.run", { runId: narrow.waits }],
    ["dashboard.attention", {}],
    ["dashboard.agents", {}],
  ])
    await page.rpc(method, params, { cookie });

  // What a caller has already is not sent again, until something moved.
  const revisions = {};
  // The overview's of one who sees nothing of the machine, which moves by itself.
  const reader = (method) => (method === "dashboard.overview" ? "viewer" : "alice");
  for (const method of ["dashboard.overview", "dashboard.runs", "dashboard.attention", "dashboard.agents"]) {
    revisions[method] = (await quiet(reader(method), method, {})).result?.revision ?? "none";
    await as(reader(method), method, { since: revisions[method] });
    await as("bob", method, { since: revisions[method] });
  }
  await as("alice", "dashboard.overview", { since: "" });
  await as("alice", "dashboard.session", { since: "x" });
  await as("alice", "dashboard.session", { principalId: "owner" });
  await as("alice", "dashboard.overview", { daemon: "member" });
  await daemon.must("inputs.answer", { requestId: alices.requestId, optionId: "ship" }, { as: people.alice });
  await daemon.until("runs.get", { runId: alices.runId }, ({ run }) => run.status === "succeeded");
  for (const [method, since] of Object.entries(revisions))
    if (method !== "dashboard.agents") await as(reader(method), method, { since });

  // A page goes on only for who was given its cursor, for what was asked, on the daemon that gave it.
  const status = ["succeeded", "failed", "waiting"];
  const first = await quiet("viewer", "dashboard.runs", { limit: 2, status });
  const cursor = first.result.data.runs.value.nextCursor;
  const asks = await quiet("viewer", "dashboard.attention", { limit: 1 });
  const next = asks.result.data.attention.value.nextCursor;
  const follow = async (of) => {
    for (const [step, name, method, params] of [
      ["the next page", "viewer", "dashboard.runs", { limit: 2, status, cursor }],
      ["a page of another length", "viewer", "dashboard.runs", { limit: 3, status, cursor }],
      ["another's cursor", "owner", "dashboard.runs", { limit: 2, status, cursor }],
      ["a cursor for another question", "viewer", "dashboard.runs", { limit: 2, cursor }],
      ["a cursor with more behind", "viewer", "dashboard.runs", { limit: 2, status, cursor: `${cursor}x` }],
      ["no cursor of its own", "viewer", "dashboard.runs", { limit: 2, status, cursor: "not.a.cursor" }],
      ["a cursor of the runs", "viewer", "dashboard.attention", { cursor }],
      ["the next that wait", "viewer", "dashboard.attention", { limit: 1, cursor: next }],
      ["too many at once", "viewer", "dashboard.runs", { limit: 101 }],
    ])
      record(step, await quiet(name, method, params, of));
  };
  await follow(daemon);

  // A hundred and twenty reads a minute, each caller for itself.
  const many = await Promise.all(Array.from({ length: 300 }, () => quiet("bob", "dashboard.session", {})));
  const refused = many.filter(({ ok }) => !ok);
  record("300 reads at once", { someRefused: refused.length > 0, tooMany: many.length - refused.length > 200 });
  const { retryAfterMs, ...details } = refused[0].error.details;
  record("one of those refused", { ...refused[0].error, details, waits: retryAfterMs > 0 && retryAfterMs <= 500 });
  await as("viewer", "dashboard.session");
  await daemon.stop();

  daemon = await start({ args: ["--dashboard"] });
  await follow(daemon);
  await daemon.stop();
}
