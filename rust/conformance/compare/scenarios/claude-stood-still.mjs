/**
 * Claude Code at work while its daemon stands still, as in a container or a machine that somebody pauses, for longer
 * than a session has to start, a cancelled turn to end and a closed one to exit. Claude Code goes on meanwhile, and so
 * does what stands between it and the Rust daemon. What the daemon makes of all that has come in is compared, how each
 * Claude Code ended, and what is left of it. Then once more for longer than the daemon's lease on a run is good for.
 */
import { rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { alive, checkout, configure, runs, step, wait, workflowOf } from "../agents.mjs";
import { everyFeature } from "../features.mjs";
import { logsOf, standInClaude, told } from "../stand-in-claude.mjs";
import { writeScript } from "../stand-in-program.mjs";
import { needsPosix } from "../systems.mjs";

export const about = "a daemon that is paused for longer than its limits, with Claude Code at work";
export const env = everyFeature;

/** Longer than a session may take to start, which is half a minute, and any grace. */
const PAUSE_S = 32;
/** Longer than a lease is good for, which is a minute. */
const LONG_S = 65;
/** As many messages as no pipe holds. */
const MANY = 1_200;

const go = (home, name) => join(home, `go-${name}`);
/** A path within a script, by its bytes in base64, so that nothing of it is read as code. */
const inScript = (path) => `Buffer.from("${Buffer.from(path).toString("base64")}", "base64").toString()`;
/** What each agent's Claude Code does while the daemon stands still, before the stand-in's own script. */
const OWN = {
  // Says nothing until then, neither that it has started.
  starts: (seen) => `while (!${seen}) Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20);`,
  // Is gone, with a turn under way.
  dies: (seen) => `setInterval(() => ${seen} && process.exit(7), 20);`,
  // The one that is ready for the next session is gone.
  spare: (seen) => `if (process.argv.includes("--await-claim")) setInterval(() => ${seen} && process.exit(7), 20);`,
};
/** The turn that each has. */
const TURNS = {
  starts: () => "hello",
  dies: () => "wedge",
  spare: () => "hello",
  cancelled: () => "slow",
  ends: (home) => `steerable ${go(home, "first")} notool`,
  calls: (home) => `steerable ${go(home, "first")}`,
  talks: () => `loop ${MANY}`,
  asks: () => `call ${JSON.stringify({ name: "Bash", input: { command: "make install" }, asks: true })}`,
  long: (home) => `steerable ${go(home, "second")}`,
};
const NAMES = Object.keys(TURNS);

export function prepare(workspace, home) {
  needsPosix("Windows cannot pause a process");
  const { claude } = standInClaude(home);
  const agents = NAMES.map((id) => {
    const command = join(home, `claude-${id}`);
    const seen = `require("node:fs").existsSync(${inScript(go(home, "first"))})`;
    const own = OWN[id] ? [`if (!["--version", "auth"].includes(process.argv[2])) { ${OWN[id](seen)} }`] : [];
    writeScript(command, [...own, `require(${inScript(claude)});`]);
    return {
      ...{ id, name: `Claude ${id}`, type: "acp", driver: "claude-agent-sdk", command },
      env: { STAND_IN_STUBBORN: "term", STAND_IN_SCRIPT: TURNS[id](home), WHICH: id },
      ...(id === "spare" && { claudeCode: { prewarm: 1 } }),
    };
  });
  configure(
    workspace,
    agents,
    NAMES.map((id) => workflowOf(id, { work: step(id) })),
  );
  checkout(workspace, home);
}

/** What the daemon said, with the runs by their names: several go on at once, and which is the first is chance. */
function inAnyOrder(said, runs) {
  const names = new Map(Object.entries(runs).map(([name, id]) => [id, name]));
  const plain = (line) =>
    JSON.stringify(line)
      .replace(/\d{4}-\d\d-\d\dT[\d:.]+Z /, "")
      .replace(/run_[\w-]+/g, (id) => names.get(id) ?? "spare");
  for (const part of ["stderr", "beside"]) {
    const lines = said[part]?.map(plain).sort();
    if (lines) said[part] = lines.map((line) => JSON.parse(line));
  }
}

export async function session({ start, workspace, home, record }) {
  const daemon = await start();
  const { begin, story, asked, answer, play } = runs({
    daemon: () => daemon,
    record,
    admission: (workflowId) => ({ workflowId }),
  });
  /** Stops the daemon for so many seconds. What `meanwhile` asks, it finds when it goes on. */
  const paused = async (seconds, meanwhile) => {
    process.kill(daemon.pid, "SIGSTOP");
    await wait(500);
    const answered = meanwhile();
    await wait(seconds * 1_000);
    process.kill(daemon.pid, "SIGCONT");
    await answered;
  };
  /** What each Claude Code of this agent has noted. One that is told to end as it starts notes that first. */
  const logs = (id) => {
    const all = logsOf(home).map((lines) => lines.map((line) => JSON.parse(line)));
    return all.filter((entries) => entries.some(({ env: given }) => given?.WHICH === id));
  };
  const until = async (seen) => {
    for (let left = 300; !(await seen()) && left > 0; left--) await wait(100);
  };
  const prompted = (id) =>
    until(() =>
      logs(id)
        .flat()
        .some((entry) => entry.in?.type === "user"),
    );

  await play("spare");
  await until(() => logs("spare").length > 1);
  const ids = {};
  for (const id of ["dies", "cancelled", "ends", "calls", "asks"]) ids[id] = await begin(id);
  for (const id of Object.keys(ids)) await prompted(id);
  const question = await asked(ids.asks);
  await wait(1_000);
  ids.starts = await begin("starts");
  ids.talks = await begin("talks");
  await prompted("talks");
  await daemon.call("runs.cancel", { runId: ids.cancelled, reason: "Enough." });
  await paused(PAUSE_S, () => {
    writeFileSync(go(home, "first"), "");
    return answer(question, { optionId: question.options[0].id });
  });
  await play("spare");
  // Its call came in while the daemon stood still, so the question is asked only now.
  const late = await asked(ids.calls);
  await answer(late, { optionId: late.options[0].id });
  for (const id of Object.keys(ids)) {
    record("the run", id);
    await story(ids[id]);
  }

  ids.long = await begin("long");
  await prompted("long");
  await wait(1_000);
  await paused(LONG_S, async () => undefined);
  await wait(5_000);
  await daemon.call("runs.recovery", { runId: ids.long });
  writeFileSync(go(home, "second"), "");
  await wait(2_000);
  await daemon.call("runs.get", { runId: ids.long });
  await daemon.stop();
  inAnyOrder(daemon.transcript.at(-1).value, ids);
  await wait(1_000);
  for (const id of NAMES) {
    const pids = logs(id).flatMap((entries) => entries.find(({ pid }) => pid)?.pid ?? []);
    record(`Claude Code for "${id}" that outlived its daemon`, pids.filter(alive).length);
    for (const entries of logs(id)) record(`Claude Code for "${id}"`, told(entries.map((one) => JSON.stringify(one))));
  }
  rmSync(join(home, "claude-logs"), { recursive: true });
  // Git notes the second in which it made each branch.
  rmSync(join(workspace, ".git"), { recursive: true });
}
