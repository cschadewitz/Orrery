/**
 * One TypeScript daemon of ../feedback-takeover.mjs over a world's store, as
 * packages/cli/test/feedback-pipeline-child.ts, with the orders of the Rust one
 * (rust/crates/orrery-daemon/tests/feedback/child.rs) in the environment. It dies at the point it is given,
 * or says on lines that begin with `@@` what it read and that it is done.
 */
import { readdir } from "node:fs/promises";
import { join } from "node:path";
import { triggersModel } from "@orrery/daemon";
import { ProtectedIntakePayloadStore } from "@orrery/store";
import {
  BINDING_ID,
  openFeedbackDaemon,
  readFeedbackWorld,
} from "../../../packages/cli/test/feedback-pipeline-fixture.ts";

const orders = JSON.parse(process.env.ORRERY_TEST_FEEDBACK_DAEMON);
const say = (what, value = null) => process.stdout.write(`\n@@${what} ${JSON.stringify(value)}\n`);
const each = (list, read) => Promise.all(list.map(read));

/** Everything the pipeline keeps, through the stores and models that read it. The Rust child gives the same. */
async function reads(world, daemon) {
  const { journal, lanes, app } = daemon;
  const { stores } = app.orchestrator;
  const storeDir = join(world.configDir, "store");
  const payloads = new ProtectedIntakePayloadStore(storeDir);
  const model = triggersModel({ source: daemon.reads.source });
  const trigger = async (states) => (await model.get({ bindingId: BINDING_ID, ...states })).trigger;
  const events = await journal.events(world.repositoryId);
  const batches = await daemon.batches();
  const runs = await daemon.runs();
  const snapshot = ".generation.json";
  const names = (await readdir(join(storeDir, "private-execution"))).filter((name) => name.endsWith(snapshot));
  const generations = names.sort().map((name) => decodeURIComponent(name.slice(0, -snapshot.length)));
  return {
    binding: await daemon.binding(),
    checkpoint: await journal.checkpoint(world.repositoryId),
    baseline: await journal.baseline(world.repositoryId, BINDING_ID),
    journal: await journal.state(world.repositoryId),
    events,
    // Orrery's own comments are noted without what they say.
    payloads: await each(
      events.filter(({ event }) => event.payloadRef),
      ({ event }) => payloads.get(event),
    ),
    lane: await lanes.get(daemon.key()),
    lanes: await lanes.list(),
    batches,
    intents: await each(batches, ({ batchId }) => lanes.getIntent(batchId)),
    effects: await daemon.outbox.list(daemon.outboxId),
    runs,
    states: await each(runs, ({ id }) => app.orchestrator.getState(id)),
    logs: await each(runs, ({ id }) => stores.events.read(id)),
    inputs: await each(runs, ({ id }) => stores.execution.getInputs(id)),
    generations: await each(generations, async (id) => ({ id, holds: await stores.execution.getGeneration(id) })),
    artifacts: await each(await stores.artifacts.list(), async (artifact) => ({
      artifact,
      content: await stores.artifacts.content(artifact.id),
    })),
    trigger: await trigger({}),
    publishing: (await trigger({ laneStates: ["publishing"] })).laneViews,
    changes: daemon.changes,
    failedExecutions: daemon.failedExecutions,
  };
}

const world = await readFeedbackWorld(orders.root);
const daemon = await openFeedbackDaemon(world, {
  fence: orders.fence,
  skewMs: orders.skewMs,
  bound: orders.bound,
  at: (reached) => {
    if (reached === orders.point) process.kill(process.pid, "SIGKILL");
  },
});
for (let i = 0; i < orders.cycles; i++) await daemon.cycle();
if (orders.reads) say("reads", await reads(world, daemon));
if (orders.close) await daemon.close();
say("done");
process.exit(0);
