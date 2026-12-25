/** Guarded tracker writes (#348, `runTrackerWrite`) against the fake tracker: lost answers, edits and refusals. */
import { describe, expect, it } from "vitest";
import {
  DEFAULT_TRACKER_OWNERSHIP,
  TrackerWriteIntentSchema,
  TrackerWriteOutcomeSchema,
  runTrackerWrite,
  trackerCreateEffectId,
  trackerUpdateEffectId,
  type TrackerItem,
  type TrackerWriteIntent,
} from "@orrery/core";
import { FakeTracker } from "@orrery/testing/fake-tracker";

const source = { provider: "fake", instance: "memory", namespace: "project:1" };
const ref = (nativeId: string) => ({ source, nativeId });
const CREATED = "2026-01-01T00:00:00.000Z";

describe("tracker writes", () => {
  const createIntent = (fields: TrackerWriteIntent["fields"] & { title: string }): TrackerWriteIntent => ({
    kind: "tracker-create",
    effectId: trackerCreateEffectId(source, "wi_1"),
    createdAt: CREATED,
    source,
    fields,
  });
  const updateIntent = (from: TrackerItem, fields: TrackerWriteIntent["fields"]): TrackerWriteIntent => ({
    kind: "tracker-update",
    effectId: trackerUpdateEffectId(from.ref, from.revision, fields),
    createdAt: CREATED,
    ref: from.ref,
    displayId: from.displayId,
    expectedRevision: from.revision,
    fields,
  });
  const outcome = async (...args: Parameters<typeof runTrackerWrite>) => {
    const result = await runTrackerWrite(...args);
    if (result.state !== "recorded") throw new Error(result.state);
    return TrackerWriteOutcomeSchema.parse(result.outcome);
  };
  const owned = { ...DEFAULT_TRACKER_OWNERSHIP, title: "orrery" as const };

  it("gives one decision one effect id", () => {
    expect(trackerCreateEffectId(source, "wi_1")).toBe(trackerCreateEffectId({ ...source }, "wi_1"));
    expect(trackerCreateEffectId(source, "wi_1")).not.toBe(trackerCreateEffectId(source, "wi_2"));
    const id = trackerUpdateEffectId(ref("1"), "1", { title: "a", body: "b" });
    expect(trackerUpdateEffectId(ref("1"), "1", { body: "b", title: "a" })).toBe(id);
    expect(trackerUpdateEffectId(ref("1"), "2", { title: "a", body: "b" })).not.toBe(id);
    expect(() => TrackerWriteIntentSchema.parse(createIntent({ title: "a" }))).not.toThrow();
  });

  it("does not create a second item while it cannot tell whether the first exists", async () => {
    const tracker = new FakeTracker();
    const intent = createIntent({ title: "Ours" });
    tracker.failNext("write", "uncertain", { afterEffect: true });
    expect(await outcome(tracker, intent, { attempt: "new" })).toMatchObject({
      outcome: "uncertain",
      reason: "no-answer",
    });
    tracker.indexLags = true;
    expect(await outcome(tracker, intent, { attempt: "open" })).toMatchObject({
      outcome: "uncertain",
      reason: "not-found-yet",
    });
    tracker.indexLags = false;
    expect(await outcome(tracker, intent, { attempt: "open" })).toMatchObject({ outcome: "success" });
    expect(tracker.writes).toBe(1);
  });

  it("creates it when a look proves the first try never happened", async () => {
    const tracker = new FakeTracker();
    tracker.failNext("write", "uncertain");
    const intent = createIntent({ title: "Ours" });
    await outcome(tracker, intent, { attempt: "new" });
    expect(await outcome(tracker, intent, { attempt: "open" })).toMatchObject({ outcome: "success" });
    expect(tracker.all()).toHaveLength(1);
  });

  it("holds a create it could never recognise, and one that is there twice", async () => {
    const blind = new FakeTracker({ correlation: false });
    const intent = createIntent({ title: "Ours" });
    expect(await outcome(blind, intent, { attempt: "open" })).toMatchObject({ outcome: "held", reason: "cannot-tell" });
    expect(blind.writes).toBe(0);
    const twice = new FakeTracker();
    await twice.create({ title: "Ours" }, intent.effectId);
    await twice.create({ title: "Ours" }, intent.effectId);
    expect(await outcome(twice, intent, { attempt: "open" })).toMatchObject({ outcome: "held", reason: "duplicates" });
  });

  it("does not change a field people own, and names a field the tracker lacks", async () => {
    const tracker = new FakeTracker({ unsupported: ["priority"] });
    const from = tracker.add({ title: "Theirs" });
    expect(await outcome(tracker, updateIntent(from, { title: "Ours" }), { attempt: "new" })).toMatchObject({
      outcome: "failed",
      reason: "field-not-owned",
      fields: ["title"],
    });
    expect(await outcome(tracker, createIntent({ title: "Ours", priority: "high" }), { attempt: "new" })).toMatchObject(
      { outcome: "failed", reason: "unsupported", fields: ["priority"] },
    );
    expect(tracker.writes).toBe(0);
  });

  it("recognises an update whose answer was lost, even after a later look", async () => {
    const tracker = new FakeTracker();
    const from = tracker.add({ title: "Old" });
    const intent = updateIntent(from, { title: "New" });
    tracker.failNext("write", "uncertain", { afterEffect: true });
    expect(await outcome(tracker, intent, { attempt: "new", ownership: owned })).toMatchObject({
      outcome: "uncertain",
    });
    expect(await outcome(tracker, intent, { attempt: "open", ownership: owned })).toMatchObject({ outcome: "success" });
    expect(tracker.writes).toBe(1);
  });

  it("says when to try again, and refuses an intent for another source", async () => {
    const tracker = new FakeTracker();
    tracker.failNext("write", "retry-later", { retryAt: 5 });
    const intent = createIntent({ title: "Ours" });
    expect(await runTrackerWrite(tracker, intent, { attempt: "new" })).toEqual({ state: "retry-later", retryAt: 5 });
    const elsewhere = new FakeTracker({ source: { namespace: "project:2" } });
    await expect(runTrackerWrite(elsewhere, intent, { attempt: "new" })).rejects.toMatchObject({ kind: "invalid" });
  });
});
