/**
 * What an agent outside finds and may do with `orrery mcp`: the operator's tools that its credential allows,
 * a run read and driven through them, and each refusal. `wire-mcp-views` takes `toolsOf` from here.
 */
import { createServer } from "node:http";
import { fileURLToPath } from "node:url";
import { StdioMcpClient } from "../../../../packages/testing/dist/scripted-agent/stdio-mcp.js";
import { everyFeature } from "../features.mjs";
import { HELLO, auditOf, credentialsOf, editCredential, paused, withWorkflows } from "./wire-auth.mjs";

export const about =
  "orrery mcp: tools by credential, runs read, admitted, answered, continued and cancelled, the host";
export const env = everyFeature;
export const prepare = (workspace) => withWorkflows(workspace);

const CLI = fileURLToPath(new URL("../../../../packages/cli/dist/main.js", import.meta.url));

/** `orrery mcp` as an agent starts it: `tools(step)` records what it is offered, `use` what a tool answers. */
export function toolsOf(daemon, token, { flags = everyFeature, url = daemon.url.origin } = {}) {
  const { ORRERY_EXPERIMENTAL = "", ORRERY_INCUBATING = "" } = flags;
  const client = new StdioMcpClient({
    command: process.execPath,
    args: [CLI, "mcp", "--endpoint", url],
    env: { ORRERY_EXPERIMENTAL, ORRERY_INCUBATING, ORRERY_MCP_TOKEN: token, HOME: daemon.home },
  });
  const ready = client.start();
  ready.catch(() => undefined);
  return {
    tools: async (step) => daemon.record(step, await ready),
    async use(name, args, { quiet = false } = {}) {
      await ready;
      const said = await client.callTool(name, args).catch((error) => ({ refused: error.message }));
      const { structuredContent, content, isError, refused } = said;
      const answer = structuredContent ?? content ?? refused;
      if (!quiet) daemon.record(`${name} ${JSON.stringify(args)}`, { ...(isError && { isError }), answer });
      return answer;
    },
    close: () => client.close(),
  };
}

/** What a value is made of: a machine measures itself, so only that can be the same twice. */
const madeOf = (value) => {
  if (Array.isArray(value)) return [...new Set(value.map((one) => JSON.stringify(madeOf(one))))].sort();
  if (value === null || typeof value !== "object") return typeof value;
  return Object.fromEntries(Object.entries(value).map(([key, one]) => [key, madeOf(one)]));
};

export async function session({ start, cli, record }) {
  let daemon = await start();
  const { issue, revoke } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const everything = { workflows: "*", runs: "all" };
  const people = {};
  for (const [name, options] of [
    ["owner", { preset: "owner" }],
    ["operator", { preset: "operator" }],
    ["viewer", { preset: "viewer" }],
    ["client", { preset: "client", scope: { workflows: ["wire-gate"], runs: "owned" } }],
    ["another", { preset: "client", scope: { workflows: ["wire-gate"], runs: "owned" } }],
    ["watcher", { permissions: ["host.telemetry.read"], scope: everything }],
    ["planner", { permissions: ["plan.read"], scope: { workflows: "*", runs: "owned", plans: ["none"] } }],
    ["nobody", { permissions: ["agents.ping"], scope: everything }],
  ])
    people[name] = await issue(name, options);

  // A daemon that says no ends it. An owner with every feature may call more operations than the answer has room for.
  const url = daemon.url.origin;
  const mcp = (token) => cli(["mcp", "--endpoint", url], { ...env, ORRERY_MCP_TOKEN: token });
  await mcp(`orca1.${"A".repeat(12)}.${"B".repeat(43)}`);
  await mcp(people.owner.token);

  // They begin together, and nothing is asked before all have.
  const given = {};
  const named = ["operator", "viewer", "client", "another", "watcher", "planner", "nobody"];
  for (const name of named) given[name] = toolsOf(daemon, people[name].token);
  for (const name of named) await given[name].tools(`the tools of the ${name}`);
  const found = await given.operator.use("discover_orrery", {});
  for (const name of ["viewer", "client", "watcher"]) await given[name].use("discover_orrery", {});
  const { target } = found;
  const elsewhere = { ...target, instanceId: "00000000-0000-4000-8000-000000000000" };

  // The host this daemon runs on, for who may see it, and of this daemon alone.
  const host = async (step, by, args = { target }) => {
    let answer = await given[by].use("get_daemon_resources", args, { quiet: true });
    // While one observation is being made there is none to give.
    for (const end = Date.now() + 30_000; /retry later/.test(JSON.stringify(answer)) && Date.now() < end;) {
      await new Promise((next) => setTimeout(next, 250));
      answer = await given[by].use("get_daemon_resources", args, { quiet: true });
    }
    record(step, answer.storage ? Object.keys(madeOf(answer)).sort() : answer);
  };
  await host("the host for the watcher", "watcher");
  for (const args of [{}, { target: elsewhere }, { target, path: "/" }, { target, pid: 1 }])
    await given.watcher.use("get_daemon_resources", args);
  await given.client.use("get_daemon_resources", { target });
  const { token: viewers } = people.viewer;
  await daemon.call("operator.hostResources", { target }, { as: viewers });

  // What there is to read, by whom.
  const guards = async (by, vars = {}) => {
    const checked = await given[by].use("preflight_launch", {
      target,
      purpose: "workflow",
      workflowId: "wire-gate",
      vars,
    });
    return {
      workflowId: "wire-gate",
      workflowVersion: checked.workflowVersion,
      expectedWorkflowRevision: checked.expectedWorkflowRevision,
      expectedConfigGeneration: checked.expectedConfigGeneration,
      vars,
    };
  };
  const vars = { topic: { slug: "mcp", title: "MCP" } };
  const command = await guards("client", vars);
  await guards("viewer", vars);
  const admit = (by, key, more = {}, at = target) =>
    given[by].use("start_workflow", {
      target: at,
      command: { ...command, ...more },
      ...(key && { retry: { idempotencyKey: key } }),
    });
  const first = await admit("client", "first");
  await admit("client", "first");
  await admit("client", "first", { vars: {} });
  await admit("client", undefined);
  await admit("client", "stale", { expectedWorkflowRevision: "stale" });
  await admit("client", "elsewhere", {}, elsewhere);
  await admit("client", "another", { workflowId: "wire-parent" });
  await admit("viewer", "viewer");
  const { operationId, result } = first;
  const { runId } = result;
  for (const by of ["client", "another", "operator"]) {
    await given[by].use("get_admission", { target, operationId });
    await given[by].use("reconcile_admission", { target, operationId });
  }
  const waiting = await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  await paused(daemon, runId);
  const [gate] = waiting.result.inputs;

  // The demo's runs are named by their time. One that was asked for has a random name, and runs are listed by name.
  const older = { workflowId: "ai-sdlc" };
  const reads = [
    ["list_runs", { ...older, limit: 2 }],
    ["list_runs", { workflowId: "wire-gate" }],
    ["list_steps", { runId }],
    ["list_children", { runId }],
    ["get_events", { runId, limit: 3 }],
    ["list_approvals", { runId }],
    ["list_artifacts", { runId }],
    ["get_run_provenance", { runId }],
    ["list_launch_choices", {}],
    ["list_workflows", { limit: 2 }],
    ["get_workflow_graph", { workflowId: "wire-gate", workflowVersion: "1" }],
    ["get_configuration_status", {}],
    ["list_agents", {}],
    ["list_requests", {}],
    ["list_work_items", {}],
    ["get_plan", {}],
    ["get_plan", { planId: "none" }],
    ["get_schedule", { planId: "none" }],
    ["list_daemons", {}],
    ["get_agent_session", { runId, stepRunId: gate.stepRunId }],
  ];
  for (const by of ["operator", "client", "another", "planner"])
    for (const [name, args] of reads) await given[by].use(name, { target, ...args });
  const page = await given.operator.use("list_runs", { target, ...older, limit: 1 });
  const cursor = page.nextCursor ?? "none";
  await given.operator.use("list_runs", { target, ...older, limit: 1, cursor });
  await given.viewer.use("list_runs", { target, ...older, limit: 1, cursor });
  for (const args of [
    { target, limit: 0 },
    { target, cursor: "none" },
    { target, status: "nothing" },
    { target: elsewhere },
    {},
    { target, x: 1 },
  ])
    await given.operator.use("list_runs", args);

  // An artifact's words come with a digest, and no more of them than was asked for.
  const { runs } = await daemon.must("runs.list", { limit: 50, status: ["succeeded"] });
  let one;
  for (const { id } of runs) {
    const { artifacts } = await daemon.must("artifacts.list", { runId: id }, { quiet: true });
    if (artifacts.length > 0) one ??= { runId: id, artifactId: artifacts[0].id };
  }
  for (const by of ["operator", "client"]) await given[by].use("get_artifact", { target, ...one });
  await given.operator.use("get_artifact", { target, ...one, maxBytes: 4 });
  await given.operator.use("get_artifact", { target, ...one, runId });

  // Answered as it was shown, by who may, once; then taken on.
  const decision = { lifetime: "durable", runId, stepRunId: gate.stepRunId, requestId: gate.id, resume: false };
  const answer = (by, more, key) =>
    given[by].use("respond_to_approval", {
      target,
      decision: { ...decision, optionId: "ship", ...more },
      ...(key && { retry: { idempotencyKey: key } }),
    });
  await answer("viewer", {});
  await answer("another", {});
  await answer("client", { optionId: "perhaps" });
  await answer("client", { presentationRevision: "stale" });
  const status = (by, kind, key) => given[by].use("get_command_status", { target, command: kind, idempotencyKey: key });
  await status("client", "answer", "yes");
  await answer("client", { presentationRevision: gate.presentationRevision }, "yes");
  await answer("client", { presentationRevision: gate.presentationRevision }, "yes");
  await answer("client", { optionId: "hold" });
  await status("client", "answer", "yes");
  await status("another", "answer", "yes");
  const { result: answered } = await daemon.call("runs.get", { runId });
  const boundary = { runId, expectedBoundary: answered?.continuation?.expectedBoundary ?? "none" };
  const take = (by, key, more = {}) =>
    given[by].use("continue_run", { target, command: { ...boundary, ...more }, retry: { idempotencyKey: key } });
  await take("client", "early", { expectedBoundary: "stale" });
  await take("another", "theirs");
  const going = await take("client", "on");
  const continuationId = going.result?.continuationId ?? "none";
  // What was started goes on by itself: all of it is read once nothing is left to do.
  await daemon.until("continuations.get", { continuationId }, ({ state }) => ["settled", "blocked"].includes(state));
  await daemon.until("runs.get", { runId }, ({ run }) => run.status === "succeeded");
  for (const by of ["client", "another"])
    for (const name of ["get_continuation", "reconcile_continuation"])
      await given[by].use(name, { target, continuationId });
  await given.client.use("get_events", { target, runId, limit: 50 });

  // And another is cancelled.
  const second = (await admit("client", "second")).result.runId;
  await daemon.until("inputs.list", { runId: second }, ({ inputs }) => inputs.length > 0);
  await paused(daemon, second);
  const cancel = (by, key) =>
    given[by].use("cancel_run", { target, runId: second, reason: "Not now.", retry: { idempotencyKey: key } });
  await cancel("viewer", "no");
  await cancel("another", "no");
  await cancel("client", "stop");
  await cancel("client", "stop");
  await status("client", "cancel", "stop");
  await audit("a run through the tools");

  // Something to do that is a request, for who may give one.
  const request = { title: "Tidy up", body: "Sweep the floor." };
  for (const by of ["operator", "client"]) {
    const checked = await given[by].use("preflight_launch", {
      target,
      purpose: "request",
      workflowId: "wire-gate",
      request,
    });
    await given[by].use("submit_request", {
      target,
      command: {
        request,
        workflowId: "wire-gate",
        workflowVersion: checked.workflowVersion ?? "1",
        expectedWorkflowRevision: checked.expectedWorkflowRevision ?? "none",
        expectedConfigGeneration: checked.expectedConfigGeneration ?? "none",
      },
      retry: { idempotencyKey: "a request" },
    });
  }

  // Tools that are not offered, and what is no argument of one.
  for (const name of ["resume_run", "create_workflow_draft", "publish_workflow_draft", "nothing"])
    await given.operator.use(name, { target });
  await given.client.use("start_workflow", { target, command, retry: { idempotencyKey: "x" }, admit: { by: "me" } });
  await given.client.use("cancel_run", { target, runId, principal: "operator" });

  // A credential that is narrowed or gone is so at the next call.
  editCredential(daemon.workspace, people.operator.id, (credential) => (credential.permissions = ["runs.read"]));
  await given.operator.tools("the operator was narrowed, and keeps what it began with");
  await given.operator.use("get_configuration_status", { target });
  await given.operator.use("list_runs", { target, ...older, limit: 1 });
  await given.operator.use("cancel_run", { target, runId, reason: "No." });
  await revoke(people.client.id);
  await given.client.use("list_runs", { target });
  await given.client.use("get_admission", { target, operationId });
  await audit("less and less");

  // An answer that never comes, and one that is too long for a tool.
  const seen = [];
  let says = "";
  const other = createServer((request, response) => {
    const parts = [];
    request.on("data", (part) => parts.push(part));
    request.on("end", () => {
      const { id, method } = JSON.parse(Buffer.concat(parts).toString("utf8"));
      seen.push(method);
      if (method === "operator.discover")
        return response.end(JSON.stringify({ kind: "response", id, ok: true, result: found }));
      if (says === "") return request.socket.destroy();
      response.writeHead(says.status ?? 200, { "content-type": "application/json", ...says.headers });
      response.end(says.text ?? JSON.stringify({ kind: "response", id, ok: true, result: says.result }));
    });
  });
  await new Promise((ready) => other.listen(0, "127.0.0.1", ready));
  const through = toolsOf(daemon, viewers, { url: `http://127.0.0.1:${other.address().port}` });
  await through.tools("the tools of a daemon that only says so");
  for (const [step, answers] of [
    ["is lost", ""],
    ["is redirected", { status: 302, headers: { location: "/login" }, text: "Moved" }],
    ["is no answer", { text: "{" }],
    ["is of another shape", { result: { runs: "many" } }],
    ["is very long", { result: { items: ["x".repeat(3_000_000)] } }],
  ]) {
    says = answers;
    record(`an answer ${step}`, null);
    await through.use("list_runs", { target });
    await through.use("cancel_run", { target, runId, reason: "No." });
  }
  record("what was asked", [...new Set(seen)].sort());
  await through.close();
  other.close();
  for (const one of Object.values(given)) one.close();
  await daemon.stop();

  // Started again it is another daemon to its tools; one with nothing turned on, or that only reads, offers less.
  daemon = await start({ env: { ORRERY_EXPERIMENTAL: "", ORRERY_INCUBATING: "" } });
  const { token } = people.owner;
  const plain = toolsOf(daemon, token, { flags: {} });
  await plain.tools("an owner's tools with nothing turned on");
  await plain.use("list_runs", { target, ...older, limit: 1 });
  await plain.use("list_agents", { target });
  plain.close();
  const flagged = toolsOf(daemon, token);
  await flagged.tools("a client that knows more than the daemon");
  flagged.close();
  await daemon.stop();
  daemon = await start({ args: ["--read-only"], env: { ...env, ORRERY_INCUBATING: "coordinator" } });
  const only = toolsOf(daemon, people.viewer.token);
  await only.tools("a viewer's tools on a daemon that only reads");
  await daemon.call("hello", HELLO, { as: people.viewer.token, quiet: true });
  only.close();
  await daemon.stop();
}
