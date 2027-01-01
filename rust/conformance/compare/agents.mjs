/** What the scenarios with whole agents share: their agents and workflows, and a person at their runs. */
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { inOrder } from "./workspace.mjs";

export const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Whether this process runs. One that has ended and that nobody has waited for does not. */
export function alive(pid) {
  try {
    process.kill(pid, 0);
    if (process.platform === "win32") return true;
    return !execFileSync("ps", ["-o", "stat=", "-p", pid], { encoding: "utf8" }).startsWith("Z");
  } catch {
    return false;
  }
}

/** A workflow whose steps run one after another. */
export function workflowOf(id, nodes) {
  const ids = ["start", ...Object.keys(nodes), "end"];
  return {
    id,
    name: id.replaceAll("-", " "),
    version: "1",
    start: "start",
    nodes: { start: { type: "start" }, ...nodes, end: { type: "end", outcome: "success" } },
    edges: ids.slice(1).map((to, i) => ({ from: ids[i], to })),
  };
}

/** A step of this agent, which gets one attempt. */
export const step = (agent, more = {}) => ({
  type: "agent",
  agent,
  prompt: "Go on.",
  completion: { maxFollowUps: 0, maxAttempts: 1 },
  ...more,
});

/** Adds them to the workspace, whose runs then ask a person and work in worktrees of its own checkout. */
export function configure(workspace, agents, workflows) {
  const files = workflows.map((definition) => {
    const file = join(workspace, `${definition.id}.yaml`);
    writeFileSync(file, JSON.stringify(definition, undefined, 2));
    return `  - ${file}\n`;
  });
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8")
      .replace(/^version: 1$/m, "version: 2")
      .replace(/^agents:\n/m, `agents:\n${agents.map((one) => `  - ${JSON.stringify(one)}\n`).join("")}`)
      .replace(/^workflows:\n/m, `workflows:\n${files.join("")}`)
      .replace(/^humanInput:\n {2}mode: auto\n {2}option: approve\n/m, "humanInput:\n  mode: pause\n")
      .replace(/^ {2}provider: local\n {2}root: /m, "  provider: git-worktree\n  repo: "),
  );
}

/** Makes the workspace a checkout with one commit, which is the same in every play. */
export function checkout(workspace, home) {
  const at = { GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z" };
  const env = { PATH: process.env.PATH, HOME: home, ...at };
  const git = (...args) => execFileSync("git", args, { cwd: workspace, stdio: "ignore", env });
  writeFileSync(join(workspace, ".gitignore"), "*\n");
  git("init", "-q", "-b", "main");
  git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "--allow-empty", "-m", "init");
}

const settled = ({ run }) => ["completed", "succeeded", "failed", "cancelled"].includes(run.status);

/** Runs of `daemon()`, which may be another one after a restart. `admission` gives what a run is admitted with. */
export function runs({ daemon, record, admission }) {
  let count = 0;
  const begin = async (...what) => {
    const params = { ...admission(...what), idempotencyKey: `run-${++count}` };
    return (await daemon().call("runs.admit", params)).result?.runId;
  };
  /** What a run did, once it has ended. */
  const story = async (runId) => {
    await daemon().until("runs.get", { runId }, settled);
    const events = [];
    for (let page = { hasMore: true }; page.hasMore;) {
      const params = { runId, limit: 500, after: page.nextCursor };
      page = (await daemon().call("runs.events", params, { quiet: true })).result;
      events.push(...page.events);
    }
    record("runs.events", inOrder(events));
    const { result } = await daemon().call("runs.get", { runId, operations: true }, { quiet: true });
    record("what its agents say they used", result.run.operations.usage);
  };
  /** What a run asks: the first of it, or what it asks next. */
  const asked = async (runId, before) => {
    const next = ({ id }) => id !== before?.id;
    const { result } = await daemon().until("inputs.list", { runId }, ({ inputs }) => inputs.some(next));
    return result.inputs.find(next);
  };
  const answer = async ({ id: requestId, live }, option) =>
    daemon().call("inputs.answer", { requestId, ...(live && { live: live.target }), ...option });
  /** A run to its end, and its id; whatever it asks on the way is allowed. */
  const play = async (...what) => {
    const runId = await begin(...what);
    const answered = new Set();
    for (let ended = false; !ended; await wait(100)) {
      const { result } = await daemon().call("inputs.list", { runId }, { quiet: true });
      const input = result.inputs.find(({ id }) => !answered.has(id));
      if (input) await answer(input, { optionId: input.options[0].id });
      if (input) answered.add(input.id);
      ended = settled((await daemon().call("runs.get", { runId }, { quiet: true })).result);
    }
    await story(runId);
    return runId;
  };
  /** Done once the run's log says that its agent uses a tool. */
  const working = async (runId) => {
    const uses = ({ type, payload }) => type === "agent.update" && payload.update.kind === "tool_call";
    for (let left = 300; left > 0; left--) {
      const { result } = await daemon().call("runs.events", { runId }, { quiet: true });
      if (result.events.some(uses)) return;
      await wait(100);
    }
  };
  /** The step of a run that does its work. */
  const stepOf = async (runId) => {
    const { result } = await daemon().call("runs.get", { runId }, { quiet: true });
    return result.steps.find(({ nodeId }) => nodeId === "work").id;
  };
  /** A run whose step was cut off: nobody knows what that did before, so a person has to say. Then to its end. */
  const runAgain = async (runId, meanwhile) => {
    await daemon().call("runs.resume", { runId });
    const decision = { decision: "run-again", note: "It did nothing." };
    await daemon().call("runs.reviewEffect", { runId, stepRunId: await stepOf(runId), ...decision });
    // Answered once the run is over.
    const resumed = daemon().call("runs.resume", { runId }, { quiet: true });
    await meanwhile?.();
    record("a run that was cut off, resumed", await resumed);
    await story(runId);
  };
  return { begin, story, asked, answer, play, working, stepOf, runAgain };
}
