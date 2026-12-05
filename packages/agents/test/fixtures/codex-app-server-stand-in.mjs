// A stand-in for `codex app-server` (#1166): answers Orrery's requests from the JSON file named by
// ORRERY_STAND_IN_ANSWERS, one turn = one agent message then turn/completed. It records its
// arguments and the variables named in ORRERY_STAND_IN_ECHO to ORRERY_STAND_IN_LOG, and with
// ORRERY_STAND_IN_CHILD set starts a child that ignores SIGTERM (for the reaping tests).
import { appendFileSync, readFileSync } from "node:fs";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";

const answers = JSON.parse(readFileSync(process.env.ORRERY_STAND_IN_ANSWERS, "utf8"));
const log = (entry) =>
  process.env.ORRERY_STAND_IN_LOG && appendFileSync(process.env.ORRERY_STAND_IN_LOG, JSON.stringify(entry) + "\n");
const echo = Object.fromEntries(
  (process.env.ORRERY_STAND_IN_ECHO ?? "")
    .split(",")
    .filter(Boolean)
    .map((k) => [k, process.env[k] ?? null]),
);
log({ argv: process.argv.slice(2), env: echo, pid: process.pid, cwd: process.cwd() });
if (process.env.ORRERY_STAND_IN_CHILD) {
  const child = spawn("sh", ["-c", "trap '' TERM HUP; while :; do sleep 1; done"], {
    stdio: "ignore",
    detached: false,
  });
  log({ child: child.pid });
}
// ORRERY_STAND_IN_LINGER: runs on after its input ends, as an app-server stuck in work would.
if (process.env.ORRERY_STAND_IN_LINGER) setInterval(() => undefined, 1_000);
const say = (m) => process.stdout.write(JSON.stringify(m) + "\n");
let turns = 0;
createInterface({ input: process.stdin }).on("line", (line) => {
  const msg = JSON.parse(line);
  log({ method: msg.method });
  if (msg.id === undefined || !msg.method) return;
  if (msg.method === "turn/start") {
    const turnId = `turn_${++turns}`;
    say({ id: msg.id, result: { turn: { id: turnId, status: "inProgress" } } });
    setTimeout(() => {
      say({
        method: "item/completed",
        params: {
          threadId: "thr_1",
          turnId,
          item: { type: "agentMessage", id: `m${turns}`, text: "hello from the host", phase: "final_answer" },
        },
      });
      say({
        method: "turn/completed",
        params: { threadId: "thr_1", turn: { id: turnId, status: "completed", error: null } },
      });
    }, 10);
    return;
  }
  if (msg.method in answers) say({ id: msg.id, result: answers[msg.method] });
  else say({ id: msg.id, error: { code: -32600, message: `unknown variant \`${msg.method}\`` } });
});
