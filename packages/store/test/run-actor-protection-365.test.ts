/**
 * #365: the public run log names who acted and never the credential they used. The sealed
 * execution record keeps the whole actor, which is where resume and admission checks read it.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { afterEach, expect, it } from "vitest";
import type { OrreryEventInput } from "@orrery/core";
import { FileExecutionStore, JsonlEventStore, ProtectedEventStore, executionEvents } from "@orrery/store";

const directories: string[] = [];
afterEach(async () => {
  for (const dir of directories.splice(0)) await rm(dir, { recursive: true, force: true });
});

const actor = { principalId: "alice", credentialId: "cred-alice-1" };
const created = (sealed: boolean): Omit<OrreryEventInput, "runId"> => ({
  type: "run.created",
  payload: {
    actor,
    workflowId: "wf",
    workflowVersion: "1",
    workspace: { hostId: "h", cwd: "/" },
    vars: {},
    ...(sealed ? { executionInputsStored: true as const } : {}),
  },
});
const rest: Omit<OrreryEventInput, "runId">[] = [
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
  { type: "human.answered", payload: { stepRunId: "s1", requestId: "in_1", answer: "go", actor } },
  { type: "run.cancelled", payload: { reason: "stop", actor } },
];

it.each([true, false])("keeps only the principal id in the public log (sealed run: %s)", async (sealed) => {
  const dir = await mkdtemp(join(tmpdir(), "orrery-run-actor-"));
  directories.push(dir);
  const runId = "run-actor";
  const execution = new FileExecutionStore(dir);
  if (sealed)
    await execution.putInputs({
      runId,
      workflowId: "wf",
      workflowVersion: "1",
      vars: {},
      sensitiveNames: [],
      secrets: [],
    });
  const events = new ProtectedEventStore(new JsonlEventStore(dir), execution);
  for (const event of [created(sealed), ...rest]) await events.append({ ...event, runId } as OrreryEventInput);

  const stored = await new ProtectedEventStore(new JsonlEventStore(dir), new FileExecutionStore(dir)).read(runId);
  const actors = stored.flatMap((e) => ("actor" in e.payload && e.payload.actor ? [e.payload.actor] : []));
  expect(actors).toEqual([{ principalId: "alice" }, { principalId: "alice" }, { principalId: "alice" }]);
  expect(JSON.stringify(stored)).not.toContain("cred-alice-1");
  if (!sealed) return;
  // The sealed originals still carry the credential, for resume and admission checks.
  const restored = await executionEvents(stored, new FileExecutionStore(dir));
  const sealedActors = restored.flatMap((e) => ("actor" in e.payload && e.payload.actor ? [e.payload.actor] : []));
  expect(sealedActors).toEqual([actor, actor, actor]);
});
