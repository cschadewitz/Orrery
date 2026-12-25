/**
 * Hooks (the `hooks` flag) that only watch: each event of a run and of the daemon, what is tried again,
 * and daemons that are killed while a hook works, at an event and at a gate.
 */
import { appendFileSync, existsSync, mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import {
  cut,
  first,
  hangs,
  hooked,
  hookedEnv,
  http,
  program,
  runToItsEnd,
  says,
  set,
  trustHooks,
  withWeb,
  writeHooks,
  written,
} from "../hooked.mjs";

export const about = "what hooks are told of a run and of the daemon, tried again, and told again after a crash";
export const env = hookedEnv;

/** What a hook may only watch within a run, but for `permission.decided`, which has no fixed place in the log. */
const IN_A_RUN = [
  "run.started",
  "run.paused",
  "run.resumed",
  "run.finished",
  "step.started",
  "step.waiting",
  "step.finished",
  "node.transition",
  "agent.session.opened",
  "agent.session.closed",
  "tool.post",
  "input.opened",
  "input.answered",
  "artifact.recorded",
];
const OF_THE_DAEMON = ["plan.changed", "memory.changed", "config.applied", "daemon.started", "daemon.stopping"];

/** What the web says to those that watch: a second attempt comes a second after the first. */
const ANSWERS = {
  all: says("Thank you."),
  "broken-once": first(says("", 503), says()),
  "cut-once": first(cut, says("", 201)),
  "hangs-once": first(hangs, says()),
  moved: says("", 307, { location: "/all" }),
};
const once = Object.keys(ANSWERS).slice(1);

const workflows = (home) => [
  hooked("watched", { write: written("hooked-note"), ask: { type: "gate", question: "Go on?" } }, [
    { id: "all", event: IN_A_RUN, http: http("all", { signingKey: { secret: "hook-key" } }) },
    {
      id: "whole",
      event: ["agent.session.opened", "tool.post", "input.answered"],
      http: http("all?whole=1", { headers: { "X-Word": { secret: "hook-word" }, "x-plain": "As it is." } }),
      payload: "full",
    },
    ...once.map((id) => ({ id, event: "run.finished", http: http(id), ...(id === "hangs-once" && { timeout: 1 }) })),
    {
      id: "program",
      event: "run.finished",
      command: { ...program(home, "watch"), args: ["one", "$two", "th ree"] },
      env: { PLAIN: "as it is", WORD: { secret: "hook-word" } },
    },
    { id: "program-fails", event: "run.finished", command: program(home, "fail") },
  ]),
  hooked("decided", { first: written("allowed"), then: written("asked") }, [
    { id: "decisions", event: "permission.decided", http: http("all?decided") },
  ]),
  hooked("slow", { it: set }, [
    { id: "slow-web", event: "run.finished", http: http("slow-web") },
    { id: "slow-program", event: "run.finished", command: program(home, "slow") },
  ]),
  hooked("slow-gate", { it: set }, [
    { id: "slow-gate", event: "step.pre", match: { node: "it" }, http: http("slow-gate") },
  ]),
];

const DAEMON_HOOKS = [
  { id: "daemon", event: OF_THE_DAEMON, http: http("all?daemon") },
  { id: "notes", event: "memory.changed", payload: "full", http: http("all?notes") },
];

export function prepare(workspace, home) {
  const told = join(home, "told");
  mkdirSync(told);
  // The name of the scratch folder is new each time.
  const masked = "sed 's/orrery-hook-[A-Za-z0-9]*/orrery-hook-new/'";
  const programs = {
    watch: `cat >${told}/event.json
{ env | ${masked} | sort; printf '%s\\n' "$#" "$@"; ls -A; } >${told}/around.txt`,
    fail: "exit 3",
    slow: `cat >>${told}/slow.jsonl; echo >>${told}/slow.jsonl
while [ ! -e ${told}/go ]; do sleep 0.05; done`,
  };
  writeHooks(workspace, home, { workflows: workflows(home), programs, hooks: DAEMON_HOOKS });
}

/** Whether `holds` in time: a program that no route can contain never starts. */
async function soon(holds, ms = 20_000) {
  for (const end = Date.now() + ms; Date.now() < end; await new Promise((resolve) => setTimeout(resolve, 20)))
    if (holds()) return true;
  return false;
}
const settled = ({ state }) => state !== "pending" && state !== "running";
const succeeded = ({ run }) => run.status === "succeeded";

export function session(opened) {
  // The slow ones answer once a daemon has started for the second time.
  let ready = false;
  const slow = (answer) => (ready ? says({}) : hangs)(answer);
  const answers = { ...ANSWERS, "slow-web": slow, "slow-gate": slow };
  return withWeb(opened, workflows(opened.home), answers, async (web) => {
    const { home, record } = opened;
    let daemon = await opened.start();
    const deliveries = (runId, hookRef, done = settled) =>
      daemon.until(
        "hooks.deliveries.list",
        { runId, hookRef },
        ({ deliveries }) => deliveries.length > 0 && deliveries.every(done),
        30_000,
      );
    // Told that the daemon has started, and not trusted yet.
    await deliveries(undefined, "daemon/daemon");
    await trustHooks(daemon);

    const watched = await runToItsEnd(daemon, "watched");
    for (const id of ["all", "whole", ...once, "program"]) await deliveries(watched, `workflow/watched/${id}`);
    // Tried again after 1, 4 and 16 seconds: after two it rests a while.
    const rests = (one) => settled(one) || (one.state === "pending" && one.attempts === 2);
    await deliveries(watched, "workflow/watched/program-fails", rests);
    await deliveries(await runToItsEnd(daemon, "decided", { log: false }), "workflow/decided/decisions");
    web.tell("runs that are watched");
    const hookRef = "workflow/watched/program";
    const { events } = (await daemon.call("runs.events", { runId: watched }, { quiet: true })).result;
    for (const seq of [0, ...events.map((event) => event.seq), 1_000])
      await daemon.call("hooks.test", { hookRef, recorded: { runId: watched, seq } });
    await daemon.call("hooks.test", { hookRef, recorded: { runId: "none", seq: 1 } });
    await daemon.must("memory.add", { kind: "convention", text: "Gulls first." });
    const noted = () => web.count("all?daemon") >= 2 && web.count("all?notes") === 1;
    record("the daemon's own hooks were told", await soon(noted));
    web.tell("the daemon's own hooks");

    // Killed while a watcher of each kind works.
    const cutOff = await runToItsEnd(daemon, "slow");
    const told = join(home, "told", "slow.jsonl");
    await soon(() => web.count("slow-web") === 1);
    await soon(() => existsSync(told) && readFileSync(told, "utf8").endsWith("\n\n") === false, 5_000);
    await daemon.stop("SIGKILL");
    web.tell("a run whose watchers were cut off");

    // Killed again, while they are told for the second time and a gate waits for its answer.
    daemon = await opened.start();
    await soon(() => web.count("slow-web") === 2);
    const { runId: gated } = await daemon.must("runs.admit", { workflowId: "slow-gate", idempotencyKey: "gated" });
    record("the gate was asked", await soon(() => web.count("slow-gate") === 1));
    await daemon.stop("SIGKILL");
    web.tell("a gate that was cut off");

    ready = true;
    appendFileSync(join(home, "told", "go"), "");
    daemon = await opened.start();
    for (const id of ["slow-web", "slow-program"]) await deliveries(cutOff, `workflow/slow/${id}`);
    await daemon.call("runs.get", { runId: gated });
    await daemon.call("runs.resume", { runId: gated });
    await daemon.until("runs.get", { runId: gated }, succeeded, 20_000);
    await daemon.call("runs.events", { runId: gated });
    web.tell("all of it again");
    await daemon.stop();
  });
}
