// Logs on disk as a daemon before #365 wrote them, whose actors hold the id of a credential: a page of
// `runs.events`, and what a subscription sends of them, replayed and live. The lines are the store's of
// world.mjs, written as they are.
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { FakeClock } from "@orrery/core";
import { ReadModel } from "@orrery/daemon";
import { fileStores } from "@orrery/store";
import { Subscription } from "../../../packages/daemon/src/subscriptions.js";
import { world } from "./world.mjs";

const { events } = await world();

async function legacy({ runId, since, protocol }) {
  const dir = mkdtempSync(join(tmpdir(), "orrery-legacy-"));
  const file = join(dir, "runs", `${runId}.jsonl`);
  const lines = events.filter((event) => event.runId === runId).map((event) => `${JSON.stringify(event)}\n`);
  mkdirSync(join(dir, "runs"));
  writeFileSync(file, lines.join(""));
  try {
    const stores = fileStores(dir);
    const eventsRange = (id, range) => stores.events.readRange(id, range);
    const lastSeq = (id) => stores.events.lastSeq(id);
    const reads = new ReadModel({ orchestrator: { clock: new FakeClock(), lastSeq, eventsRange } });
    const page = await reads.runsEvents({ runId, limit: 500 });
    let live;
    const frames = [];
    const subscription = new Subscription({
      id: "sub",
      params: { runId, since, protocol },
      source: { subscribe: (listener) => ((live = listener), () => {}), eventsRange },
      send: (frame) => frames.push([frame.method, frame.params]),
      // No window closes by itself while this looks.
      batchMs: 60_000,
    });
    const replayed = await subscription.start();
    const replay = frames.splice(0);
    // A reader that tells again what it read from the log.
    for (const event of await stores.events.read(runId)) live(event);
    await new Promise((resolve) => setTimeout(resolve, 20));
    subscription.stop();
    return { page, replayed, replay, live: frames, untouched: readFileSync(file, "utf8") === lines.join("") };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

const now = { major: 2, minor: 171 };
const cases = [
  { runId: "run-actors", since: -1, protocol: now },
  { runId: "run-actors", since: 2, protocol: now },
  { runId: "run-actors", since: -1 },
  { runId: "run-legacy", since: -1, protocol: now },
  { runId: "run-alice", since: -1, protocol: now },
];

export default {
  disk: {
    run: legacy,
    cases: cases.map((input) => ({
      name: `${input.runId} from ${input.since}, ${JSON.stringify(input.protocol)}`,
      input,
    })),
  },
};
