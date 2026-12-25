/**
 * The coordinator on the real Claude Code, as people run it: opened with Orrery's own tools and none of Claude
 * Code's, over turns, cards, a view it designs and revises, a watch that wakes it, a cancel and two restarts.
 *
 * `ORRERY_CLAUDE_SDK_CLAUDE` names Claude Code. The model is the stand-in of the TypeScript suites, and everything it
 * is sent is compared: the instructions, the tools with their schemas, and what each call came back with.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { wait } from "../agents.mjs";
import { starts, withoutExtras } from "../coordinating.mjs";
import { everyFeature } from "../features.mjs";
import { agentsOf, bash, call, letGo, startModel } from "../real-claude.mjs";
import { prepare as gated } from "./work.mjs";

export const needs = ["ORRERY_CLAUDE_SDK_CLAUDE"];
export const about = "the coordinator on the real Claude Code, from its first turn to a restart";
export const env = everyFeature;

const SPEC = JSON.parse(
  readFileSync(new URL("../../../../packages/protocol/fixtures/agent-ui-v1/valid/minimal.json", import.meta.url)),
);

let model;

export async function prepare(workspace, home) {
  gated(workspace);
  model = await startModel();
  const [{ mcpServers: _, ...agent }] = agentsOf(model, home);
  const config = join(workspace, "orrery.config.yaml");
  const text = readFileSync(config, "utf8").replace(/^agents:\n/m, `agents:\n  - ${JSON.stringify(agent)}\n`);
  writeFileSync(config, `${text}\ncoordinator:\n  agent: ${agent.id}\n`);
}

export async function session({ start: serve, home, record, transcript }) {
  let daemon = await serve();
  const { thread } = await daemon.must("coordinator.threads.open", { title: "Real" });
  const threadId = thread.id;
  let after = -1;

  const told = (what) => record(`the model at ${what}`, model.sent());
  /** The thread once no turn runs, from where it was read last. */
  const settled = async (what, done = () => true) => {
    const quiet = ({ thread: now }) => now.runningTurn === undefined && done(now);
    const { result } = await daemon.until("coordinator.threads.get", { threadId, afterSeq: after }, quiet);
    withoutExtras(transcript.at(-1).value.result);
    after = result.thread.lastSeq ?? after;
    told(what);
  };
  const send = (text) => daemon.must("coordinator.send", { threadId, text });
  const say = async (what, text) => {
    await send(text);
    await settled(what);
  };
  const use = (tool, args = {}) => say(tool, call(`mcp__orrery-coordinator__${tool}`, args));
  /** The one action that waits for a person, decided. */
  const decide = async (decision) => {
    const { actions } = await daemon.must("coordinator.actions.list", { threadId, status: ["proposed"] });
    const [{ id: actionId, argsDigest }] = actions;
    const own = decision === "approve" ? { argsDigest } : {};
    await daemon.call("coordinator.actions.decide", { threadId, actionId, decision, ...own });
    await daemon.until("coordinator.actions.list", { threadId }, ({ actions: all }) =>
      all.every(({ status }) => !["proposed", "approved", "executing"].includes(status)),
    );
    await settled(`a card: ${decision}`);
  };

  await say("a turn", "Say hello.");
  await use("list_runs", { limit: 1 });
  // It has no tool of Claude Code's own.
  await say("a command", bash("echo yes"));

  const { runs } = await daemon.must("runs.list", {});
  await use("start_workflow", await starts(daemon, "no"));
  await decide("deny");
  await use("start_workflow", await starts(daemon, "yes"));
  await decide("approve");
  const ours = await daemon.until("runs.list", {}, ({ runs: all }) => all.length > runs.length);
  const runId = ours.result.runs.find(({ id }) => runs.every((run) => run.id !== id)).id;
  await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);

  // A view: approved once, then revised after a comment without another card.
  await use("propose_ui_view", { spec: SPEC });
  await decide("approve");
  const { views } = await daemon.must("ui.views.list", {});
  const [{ id: viewId }] = views;
  const comment = { viewId, revision: 1, text: "Shorter." };
  const { result: added } = await daemon.call("ui.feedback.add", comment);
  await use("propose_ui_view", {
    viewId,
    expectedRevision: 1,
    spec: { ...SPEC, title: "Shorter" },
    ...(added && { addresses: [added.feedback.id] }),
  });
  await daemon.call("ui.views.get", { viewId });

  // The end of a run it watches wakes it.
  await use("watch_run", { runId, until: ["finished"] });
  await daemon.must("runs.cancel", { runId });
  await settled("a watch", ({ turns }) => turns.some(({ cause }) => cause === "watch"));

  // A turn that a person ends, and one that a daemon is killed in, in a thread whose model takes its time.
  const { thread: slow } = await daemon.must("coordinator.threads.open", { title: "Slow" });
  const turnOf = async () => {
    model.requests.splice(0);
    const { turnId } = await daemon.must("coordinator.send", { threadId: slow.id, text: "SLOW" });
    for (let left = 300; model.requests.length === 0 && left > 0; left--) await wait(100);
    return turnId;
  };
  const ended = async (what) => {
    const quiet = ({ thread: now }) => now.runningTurn === undefined;
    await daemon.until("coordinator.threads.get", { threadId: slow.id }, quiet);
    told(what);
  };
  await daemon.call("coordinator.cancelTurn", { threadId: slow.id, turnId: await turnOf() });
  await ended("a cancelled turn");
  await turnOf();
  await daemon.stop("SIGKILL");
  daemon = await serve();
  await ended("a daemon that was killed");

  // The first thread goes on after each restart.
  await use("list_steps", { runId });
  await daemon.stop();
  daemon = await serve();
  await use("list_workflows");
  await daemon.call("coordinator.threads.close", { threadId, reason: "done" });
  withoutExtras(transcript.at(-1).value.body.result);
  await daemon.stop();
  letGo({ home, record, transcript });
}
