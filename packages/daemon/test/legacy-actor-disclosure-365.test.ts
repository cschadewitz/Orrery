/**
 * #365, upgrade-shaped: a log written after #371 and before #365 holds `actor.credentialId` on
 * disk. Nothing rewrites it, so every public reader scrubs it: `runs.events` and the
 * `event.appended` notification, live and on replay, show the principal id only.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { afterEach, expect, it } from "vitest";
import { systemClock, type OrreryEvent, type OrreryEventInput } from "@orrery/core";
import type { NotificationMessage } from "@orrery/protocol";
import { JsonlEventStore, fileStores } from "@orrery/store";
import { ReadModel } from "../src/read-model.js";
import { Subscription } from "../src/subscriptions.js";

const directories: string[] = [];
afterEach(async () => {
  for (const dir of directories.splice(0)) await rm(dir, { recursive: true, force: true });
});

const old = { principalId: "alice", credentialId: "cred-written-before-365" };
const runId = "run-legacy";
const legacy: Omit<OrreryEventInput, "runId">[] = [
  {
    type: "run.created",
    payload: { actor: old, workflowId: "wf", workflowVersion: "1", workspace: { hostId: "h", cwd: "/" }, vars: {} },
  },
  { type: "run.started", payload: {} },
  { type: "step.scheduled", payload: { stepRunId: "s1", nodeId: "g", nodeType: "gate", attempt: 1 } },
  { type: "step.started", payload: { stepRunId: "s1", inputArtifactIds: [] } },
  {
    type: "human.requested",
    payload: {
      stepRunId: "s1",
      requestId: "in_1",
      kind: "decision",
      question: "Go?",
      options: [{ id: "go", label: "Go" }],
    },
  },
  { type: "human.answered", payload: { stepRunId: "s1", requestId: "in_1", answer: "go", actor: old } },
  { type: "run.cancelled", payload: { reason: "stop", actor: old } },
];

async function seeded() {
  const dir = await mkdtemp(join(tmpdir(), "orrery-legacy-actor-"));
  directories.push(dir);
  // Written straight to the log file, as a pre-#365 daemon wrote it.
  const raw = new JsonlEventStore(dir);
  for (const event of legacy) await raw.append({ ...event, runId } as OrreryEventInput);
  const stores = fileStores(dir);
  // The bytes on disk are not rewritten: this is a disclosure boundary, not a migration.
  expect(JSON.stringify(await stores.events.read(runId))).toContain(old.credentialId);
  return stores;
}

const actorsOf = (events: OrreryEvent[]) => events.flatMap((e) => ("actor" in e.payload ? [e.payload.actor] : []));

it("runs.events shows a pre-#365 log's actors as principal ids only", async () => {
  const stores = await seeded();
  const reads = new ReadModel({
    orchestrator: {
      clock: systemClock,
      lastSeq: (id: string) => stores.events.lastSeq(id),
      eventsRange: (id: string, range: never) => stores.events.readRange(id, range),
    } as never,
  });
  const page = await reads.runsEvents({ runId, limit: 100 });
  expect(page.events).toHaveLength(legacy.length);
  expect(actorsOf(page.events)).toEqual([{ principalId: "alice" }, { principalId: "alice" }, { principalId: "alice" }]);
  expect(JSON.stringify(page)).not.toContain(old.credentialId);
});

it("event.appended never carries a pre-#365 credential id, on replay or live", async () => {
  const stores = await seeded();
  const stored = await stores.events.read(runId);
  let live: ((event: OrreryEvent) => void) | undefined;
  const frames: NotificationMessage[] = [];
  const subscription = new Subscription({
    id: "sub",
    params: { runId, since: -1 },
    source: {
      subscribe: (listener) => {
        live = listener;
        return () => {};
      },
      eventsRange: (id, range) => stores.events.readRange(id, range),
    },
    send: (frame) => frames.push(frame),
  });
  await subscription.start();
  // A live delivery of an old-format row (a reader re-emitting what it read) is scrubbed too.
  live!(stored.at(-1)!);
  subscription.stop();
  const appended = frames.filter((f) => f.method === "event.appended");
  expect(appended.length).toBeGreaterThanOrEqual(legacy.length);
  expect(JSON.stringify(frames)).not.toContain(old.credentialId);
  const shown = actorsOf(appended.map((f) => (f.params as { event: OrreryEvent }).event));
  expect(shown.length).toBeGreaterThan(0);
  for (const actor of shown) expect(actor).toEqual({ principalId: "alice" });
});
