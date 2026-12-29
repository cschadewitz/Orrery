/**
 * A daemon that stands still in the middle of its work, as in a container or a machine that somebody pauses. The first
 * time for longer than a turn, a cancel, a hook and a command have, while other answers come in; then for longer than
 * its leases and its sessions are good for without a sign of life. What it goes on with, and what it gives
 * up, is compared: whichever of two daemons a person has, a pause should cost the same.
 *
 * Where an answer comes in during the pause and its time is up too, both are there at once, and which of them the
 * TypeScript looks at first is chance, on a Mac at least. So what has a short limit is answered only after the pause,
 * and what is answered in it has a long one.
 */
import { rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { asking, prepareAgents, step } from "../acp-agents.mjs";
import { wait } from "../agents.mjs";
import { hooked, hookedEnv, http, program, says, set, trustHooks, withWeb, writeHooks } from "../hooked.mjs";
import { logsOf, standInClaude, told } from "../stand-in-claude.mjs";
import { needsPosix } from "../systems.mjs";

export const about = "a daemon that is paused for longer than its work, its hooks and its leases may take, and goes on";
export const env = hookedEnv;

/** What has a time limit gets this long: the daemon is stopped before that, and goes on after it. */
const LIMIT_S = 12;
/** Longer than a lease is good for, which is a minute. */
const LONG_S = 65;
const limit = { completion: { maxFollowUps: 0, maxAttempts: 1, timeoutMs: LIMIT_S * 1_000 } };
const gate = (by) => [{ it: set }, [{ id: "slow", event: "step.pre", match: { node: "it" }, timeout: LIMIT_S, ...by }]];
const go = (workspace, name) => join(workspace, "acp", name);
const until = (file) => `while [ ! -e '${file}' ]; do sleep 0.05; done`;

/** Those that the first pause is about, and those of the second. */
const first = (workspace, home) => [
  hooked("a-turn", { works: step("ends-on-go", limit) }, []),
  hooked("a-claude", { works: { ...step("claude", limit), prompt: `steerable ${go(workspace, "go")} notool` } }, []),
  hooked("a-web-hook", ...gate({ http: http("slow") })),
  hooked("a-program-hook", ...gate({ command: program(home, "slow") })),
  hooked("a-question", { asks: { type: "gate", question: "Go on?" } }, []),
];
const second = () => [
  hooked("long-turn", { works: step("ends-on-second") }, []),
  hooked("long-question", { asks: { type: "gate", question: "Still there?" } }, []),
];

export function prepare(workspace, home) {
  needsPosix("Windows cannot pause a process");
  const { claude } = standInClaude(home);
  prepareAgents(workspace, [
    "ends-on-go",
    "ends-on-second",
    { id: "stops-on-word", cancelGraceMs: LONG_S * 1_000 },
    { id: "stops-never", cancelGraceMs: LIMIT_S * 1_000 },
    { id: "claude", type: "acp", driver: "claude-agent-sdk", command: claude, args: undefined },
  ]);
  const programs = { slow: `cat >/dev/null; ${until(go(workspace, "go"))}; echo '{"decision":"continue"}'` };
  writeHooks(workspace, home, { workflows: [...first(workspace, home), ...second()], programs });
}

/** What the daemon said, with the runs by their names: several go on at once, and which is the first is chance. */
function inAnyOrder(said, runs) {
  const names = new Map(Object.entries(runs).map(([name, id]) => [id, name]));
  const plain = (line) =>
    JSON.stringify(line)
      .replace(/\d{4}-\d\d-\d\dT[\d:.]+Z /, "")
      .replace(/run_[\w-]+/g, (id) => names.get(id) ?? id);
  said.stderr = said.stderr
    .map(plain)
    .sort()
    .map((line) => JSON.parse(line));
}

const over = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

export function session(opened) {
  const { workspace, home, record } = opened;
  const waiting = [];
  const answers = { slow: (answer) => void waiting.push(answer) };
  return withWeb(opened, [...first(workspace, home), ...second()], answers, async (web) => {
    const daemon = await opened.start();
    await trustHooks(daemon);
    const { talking, question } = asking(() => daemon);
    const begin = async (workflowId) =>
      (await daemon.must("runs.admit", { workflowId, idempotencyKey: workflowId })).runId;
    const story = async (runId) => {
      await daemon.until("runs.get", { runId }, over);
      await daemon.call("runs.events", { runId });
    };
    /** Stop the daemon for so many seconds. What `meanwhile` does and asks, it finds when it goes on. */
    const paused = async (seconds, meanwhile) => {
      process.kill(daemon.pid, "SIGSTOP");
      await wait(500);
      const asked = meanwhile();
      await wait(seconds * 1_000);
      process.kill(daemon.pid, "SIGCONT");
      await asked;
    };
    const socket = await daemon.socket("a socket that stays open");

    const runs = {};
    for (const { id } of first(workspace, home)) runs[id] = await begin(id);
    runs.cancelled = await begin("acp-stops-on-word");
    runs.wedged = await begin("acp-stops-never");
    await Promise.all([
      talking(runs["a-turn"], "ends-on-go"),
      talking(runs.cancelled, "stops-on-word"),
      talking(runs.wedged, "stops-never"),
    ]);
    const { id: requestId } = await question(runs["a-question"]);
    while (web.count("slow") < 1) await wait(50);
    await wait(1_000);
    for (const runId of [runs.cancelled, runs.wedged]) await daemon.call("runs.cancel", { runId, reason: "Enough." });
    await wait(300);
    await paused(LIMIT_S + 1, () => {
      writeFileSync(go(workspace, "word"), "");
      return daemon.call("inputs.answer", { requestId, optionId: "approve" }, { patienceMs: 60_000 });
    });
    await wait(1_000);
    writeFileSync(go(workspace, "go"), "");
    for (const answer of waiting) says({ decision: "continue" })(answer);
    for (const runId of Object.values(runs)) await story(runId);
    web.tell("everything");

    const [turn, asks] = [await begin("long-turn"), await begin("long-question")];
    Object.assign(runs, { turn, asks });
    await talking(turn, "ends-on-second");
    await question(asks);
    await paused(LONG_S, async () => undefined);
    // It gives up the turn, for another daemon may have taken the run by now: a person says how that goes on. That
    // takes as long as the agent has to end its turn, and until then the run is not free.
    await wait(5_000);
    await daemon.call("runs.recovery", { runId: turn });
    await daemon.call("runs.get", { runId: turn });
    writeFileSync(go(workspace, "second"), "");
    await daemon.call("runs.resume", { runId: turn });
    const { result } = await daemon.call("runs.get", { runId: turn });
    const { id: stepRunId } = result.steps.find(({ nodeId }) => nodeId === "works");
    const review = { decision: "run-again", note: "It did nothing." };
    await daemon.call("runs.reviewEffect", { runId: turn, stepRunId, ...review });
    await daemon.call("runs.resume", { runId: turn });
    const { id } = await question(asks);
    await daemon.call("inputs.answer", { requestId: id, optionId: "approve" });
    for (const runId of [turn, asks]) await story(runId);
    record("the socket still answers", await socket?.request("later", "runs.get", { runId: turn }));
    socket?.close();
    await daemon.stop();
    inAnyOrder(daemon.transcript.at(-1).value, runs);
    for (const lines of logsOf(home)) record("Claude Code was told", told(lines));
    rmSync(join(home, "claude-logs"), { recursive: true });
  });
}
