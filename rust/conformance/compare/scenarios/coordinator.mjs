/**
 * The coordinator (the `coordinator` flag): its threads, what its tools answer an agent, and the
 * changes a person allows or refuses. Its agent is the stand-in for Claude that the TypeScript suites
 * use, told before each turn which tool to call.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { everyFeature } from "../features.mjs";
import { needsPosix } from "../systems.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "the coordinator's threads, tools, actions, mandates and watches";
export const env = everyFeature;

const STAND_IN = fileURLToPath(
  new URL("../../../../packages/agents/test/fixtures/claude-sdk-stand-in.mjs", import.meta.url),
);

export function prepare(workspace, home) {
  needsPosix("its coordinator is started by a shell script");
  gated(workspace);
  const [claude, script] = [join(home, "claude"), join(home, "script")];
  writeFileSync(script, "hello");
  writeFileSync(
    claude,
    `#!/bin/sh
if [ "$1" = "--version" ]; then echo "2.1.357 (Claude Code)"; exit 0; fi
if [ "$1" = "auth" ]; then echo '{"loggedIn":true,"authMethod":"oauth_token","apiProvider":"firstParty"}'; exit 0; fi
STAND_IN_INIT_SDK=1 STAND_IN_SCRIPT_FILE='${script}' exec '${process.execPath}' '${STAND_IN}' "$@"
`,
    { mode: 0o755 },
  );
  const agent = `  - id: standin\n    type: acp\n    driver: claude-agent-sdk\n    command: ${claude}\n`;
  const config = join(workspace, "orrery.config.yaml");
  const text = readFileSync(config, "utf8").replace(/^agents:\n/m, `agents:\n${agent}`);
  writeFileSync(config, `${text}\ncoordinator:\n  agent: standin\n`);
}

export async function run(daemon) {
  const { call, must, until, home } = daemon;
  const hello = await must("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  await call("coordinator.threads.list", {});
  await call("coordinator.daemons.list", {});
  const { thread } = await must("coordinator.threads.open", { title: "Compare" });
  const threadId = thread.id;
  const { tools } = await must("coordinator.tools.list", { threadId });
  const socket = await daemon.socket("a socket", {});
  await socket.request(1, "subscribe", { methods: ["coordinator.changed"] });

  let after = -1;
  const quiet = ({ thread: { runningTurn } }) => runningTurn === undefined;
  /** One turn, in which the agent calls `tool`. What the tool answered it is what it then says. */
  const use = async (tool, args = {}) => {
    const call = { server: "orrery-coordinator", name: tool, arguments: args };
    writeFileSync(join(home, "script"), `mcpcall ${JSON.stringify(call)}`);
    await must("coordinator.send", { threadId, text: `Use ${tool}.` });
    const { result } = await until("coordinator.threads.get", { threadId, afterSeq: after }, quiet);
    after = result.thread.lastSeq ?? after;
  };
  /** The one action that waits for a person, decided. */
  const decide = async (decision) => {
    const { actions } = await must("coordinator.actions.list", { threadId, status: ["proposed"] });
    const [{ id: actionId, argsDigest }] = actions;
    await call("coordinator.actions.decide", {
      threadId,
      actionId,
      decision: "approve",
      argsDigest: `sha256:${"0".repeat(64)}`,
    });
    const own = decision === "approve" ? { argsDigest } : {};
    await call("coordinator.actions.decide", { threadId, actionId, decision, ...own });
    await until("coordinator.actions.list", { threadId }, ({ actions: all }) =>
      all.every(({ status }) => !["proposed", "approved", "executing"].includes(status)),
    );
    await until("coordinator.threads.get", { threadId, afterSeq: after }, quiet);
  };

  // What it may read, each tool with nothing, then with what most of them need.
  const { runs } = await must("runs.list", {});
  const { plans } = await must("plans.list", {});
  const some = { runId: runs[0].id, planId: plans[0].id, workflowId: "compare", limit: 2 };
  for (const { name, effect, inputSchema } of tools) {
    if (effect !== "read") continue;
    if (!inputSchema?.required) await use(name);
    const known = Object.keys(inputSchema?.properties ?? {}).filter((key) => key in some);
    if (known.length > 0) await use(name, Object.fromEntries(known.map((key) => [key, some[key]])));
  }
  await use("nothing_like_it");

  // What needs a person: refused, allowed, and allowed ahead of time.
  const { workspaceId, instanceId } = hello.identity;
  const target = { workspaceId, instanceId };
  const start = async (slug) => {
    const vars = { topic: { slug, title: slug } };
    const checked = await must("operator.preflight", { target, purpose: "workflow", workflowId: "compare", vars });
    const { workflowId, workflowVersion, expectedWorkflowRevision, expectedConfigGeneration } = checked;
    return { command: { workflowId, workflowVersion, expectedWorkflowRevision, expectedConfigGeneration, vars } };
  };
  await use("start_workflow", await start("no"));
  await decide("deny");
  await use("start_workflow", await start("yes"));
  await decide("approve");
  const ours = await until("runs.list", {}, ({ runs: all }) => all.length > runs.length);
  const runId = ours.result.runs.find(({ id }) => runs.every((run) => run.id !== id)).id;
  await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  await use("request_mandate", {
    summary: "End it.",
    tools: ["cancel_run"],
    runs: [runId],
    maxActions: 1,
    expiresInMinutes: 5,
  });
  await decide("approve");
  await call("coordinator.mandates.list", {});
  await use("cancel_run", { runId, reason: "Not needed." });
  await use("cancel_run", { runId });
  await call("coordinator.mandates.list", { threadId });
  await use("notify_user", { title: "Done", body: "It has ended." });

  // The end of a run it watches starts a turn by itself.
  const topic = { slug: "watched", title: "watched" };
  const watched = await must("runs.start", { workflowId: "compare", vars: { topic } });
  await until("inputs.list", { runId: watched.runId }, ({ inputs }) => inputs.length > 0);
  await use("watch_run", { runId: watched.runId, until: ["finished"] });
  writeFileSync(join(home, "script"), "hello");
  await must("runs.cancel", { runId: watched.runId });
  await until("coordinator.threads.get", { threadId, afterSeq: after }, ({ thread: { turns } }) =>
    turns.some(({ cause, status }) => cause === "watch" && status !== "running"),
  );
  // The TypeScript also says which fires such a turn answers, which no client is shown (rust/DIFFERENCES.md).
  for (const turn of daemon.transcript.at(-1).value.result.thread.turns) delete turn.fires;

  await call("coordinator.cancelTurn", { threadId, turnId: "none" });
  await call("coordinator.stop", {});
  await call("coordinator.threads.close", { threadId, reason: "done" });
  await call("coordinator.send", { threadId, text: "Still there?" });
  await call("coordinator.threads.get", { threadId, limit: 5 });
  await call("coordinator.threads.list", { status: "closed" });
  socket.drain("what the socket saw");
  socket.close();
}
