/** What the agents have in common that ask for exactly what a scenario tells them to. */
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { sizeOfLogs } from "./stores.mjs";

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Make the file and wait until the scenario takes it away. */
export async function letGo(file) {
  writeFileSync(file, "");
  while (existsSync(file)) await pause(20);
  return "waited";
}

/** An agent that is told of the end of its turn, by `now()`. `told(file)` makes the file and waits for that. */
export function cancelled() {
  let now;
  const heard = new Promise((resolve) => (now = resolve));
  const told = async (file) => {
    writeFileSync(file, "");
    await heard;
    return "told";
  };
  return { now, told };
}

/** `act` on each of `actions` without waiting for the one before, but in an order that both daemons note alike. */
export const together = (actions, act) => Promise.all(actions.map((one, i) => pause(700 * i).then(() => act(one, i))));

/**
 * Wait until the logs of the runs in `cwd` rest. The daemon notes what it decided without making the agent wait,
 * and forgets what it has not written when the run ends: how much that is, is a matter of speed.
 */
async function noted(cwd) {
  for (let last = -1, rests = 0; rests < 5; await pause(50)) {
    const now = sizeOfLogs(cwd);
    rests = now === last ? rests + 1 : 0;
    last = now;
  }
}

/** Write down what came of the play `name`, once the daemon has written down what it decided. */
export async function wroteDown(cwd, name, did) {
  await noted(cwd);
  mkdirSync(join(cwd, "did"), { recursive: true });
  writeFileSync(join(cwd, "did", `${name}.json`), `${JSON.stringify(did, undefined, 2)}\n`);
}
