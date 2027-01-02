/**
 * What the Triggers view says (#1852): reason codes as words with the code kept, an unknown code
 * as sent, lanes that ask for a person first, a dispatch named only by its receipt, an effect
 * never done before its outcome, and pause or resume only where the daemon would take it.
 */
import { describe, expect, it } from "vitest";
import type { TriggerBatchView, TriggerEffectView } from "@orrery/protocol";
import {
  activeRunId,
  attentionLanes,
  attentionText,
  bindingStateText,
  cancelOffer,
  cancelReport,
  dispatchText,
  effectText,
  laneCountsText,
  openEffectReason,
  pauseAction,
  reasonText,
  sourceCountsText,
  stopReport,
  suspendedHint,
  triggersSupport,
} from "../src/runs/triggers/trigger-model.js";
import { detail } from "./fixtures-triggers.js";
import { NBSP } from "../src/ui/index.js";

const AT = "2026-12-10T12:00:00.000Z";

describe("the trigger model", () => {
  it("offers the view only with both reads, and pause only with setEnabled too", () => {
    expect(triggersSupport(["triggers.list"])).toEqual({ read: false, manage: false, inspect: false, settle: false });
    expect(triggersSupport(["triggers.list", "triggers.get"])).toEqual({
      read: true,
      manage: false,
      inspect: false,
      settle: false,
    });
    expect(triggersSupport(["triggers.setEnabled"])).toEqual({
      read: false,
      manage: false,
      inspect: false,
      settle: false,
    });
    expect(triggersSupport(["triggers.list", "triggers.get", "triggers.setEnabled"])).toEqual({
      read: true,
      manage: true,
      inspect: false,
      settle: false,
    });
    const reads = ["triggers.list", "triggers.get"];
    expect(triggersSupport([...reads, "intake.list"]).inspect).toBe(false);
    expect(triggersSupport([...reads, "intake.list", "intake.get"]).inspect).toBe(true);
    expect(triggersSupport(["intake.list", "intake.get"]).inspect).toBe(false);
    expect(triggersSupport([...reads, "triggers.settleEffect"]).settle).toBe(true);
    expect(triggersSupport(["triggers.settleEffect"]).settle).toBe(false);
  });

  it("says a reason in words with its code, and a code it does not know as sent", () => {
    expect(reasonText("round-limit")).toBe("round limit reached (round-limit)");
    expect(reasonText("from-a-newer-daemon")).toBe("from-a-newer-daemon");
    expect(bindingStateText({ state: "disabled", reason: "binding-disabled" })).toBe(
      "Paused: paused (binding-disabled)",
    );
    expect(bindingStateText({ state: "enabled" })).toBe("On");
  });

  it("counts lanes with the ones that ask for a person first, and says when there are none", () => {
    expect(laneCountsText({ idle: 2, uncertain: 1, accumulating: 1 })).toBe(
      "1 uncertain · 1 collecting feedback · 2 idle",
    );
    expect(laneCountsText({})).toBe("No pull requests yet");
    expect(attentionText({ state: "enabled", lanes: { idle: 3 } })).toBeUndefined();
    expect(attentionText({ state: "suspended", lanes: { held: 2, uncertain: 1 } })).toBe(
      `suspended until you act · 2${NBSP}lanes held · 1${NBSP}lane uncertain`,
    );
  });

  it("offers a cancel only for running runs of a binding that is on or paused, and says what it does", () => {
    const of = (state: "enabled" | "disabled" | "suspended" | "enrolling", running?: number) =>
      cancelOffer({ state, repositoryName: "acme/widgets", lanes: running === undefined ? {} : { running } });
    expect(of("enabled")).toBeUndefined();
    expect(of("suspended", 1)).toBeUndefined();
    expect(of("enrolling", 1)).toBeUndefined();
    expect(of("enabled", 2)).toMatchObject({
      label: "Pause and cancel runs",
      consequence: expect.stringContaining(`Pauses acme/widgets and cancels 2${NBSP}runs.`),
    });
    expect(of("disabled", 1)).toMatchObject({
      label: "Cancel runs",
      consequence: expect.stringContaining(`Cancels 1${NBSP}run.`),
    });
  });

  it("reports what a cancel did and did not stop, with an unknown reason as sent", () => {
    expect(cancelReport({ cancelled: [], notCancelled: [] })).toEqual({
      message: "Paused. No run was cancelled.",
      failed: false,
    });
    expect(cancelReport({ cancelled: ["a"], notCancelled: [{ runId: "b", reason: "run-ended" }] })).toEqual({
      message: `Paused. Cancelled 1${NBSP}run. 1${NBSP}run not cancelled: it had already ended.`,
      failed: false,
    });
    expect(cancelReport({ cancelled: [], notCancelled: [{ runId: "b", reason: "cancel-requested" }] })).toEqual({
      message: `Paused. No run was cancelled. 1${NBSP}run not cancelled: it was asked to stop and has not finished stopping.`,
      failed: false,
    });
    expect(
      cancelReport({
        cancelled: [],
        notCancelled: [
          { runId: "b", reason: "run-leased-elsewhere" },
          { runId: "c", reason: "from-a-newer-daemon" },
        ],
      }),
    ).toEqual({
      message: `Paused. No run was cancelled. 2${NBSP}runs not cancelled: another process is driving it; from-a-newer-daemon.`,
      failed: true,
    });
  });

  it("names an effect as left open only on the batch its lane still publishes, and only until it settles", () => {
    const lane = { state: "publishing" as const, reason: "effect-uncertain", activeBatchId: "b1" };
    const effect: TriggerEffectView = { effectId: "push-1", kind: "push", runId: "run_1", createdAt: AT };
    const uncertain = { ...effect, outcome: { outcome: "uncertain" as const, reason: "effect-uncertain", at: AT } };
    expect(openEffectReason(lane, { batchId: "b1" }, effect)).toBe("effect-uncertain");
    expect(openEffectReason(lane, { batchId: "b1" }, uncertain)).toBe("effect-uncertain");
    expect(openEffectReason(lane, { batchId: "b0" }, uncertain)).toBeUndefined();
    expect(openEffectReason({ ...lane, state: "held" }, { batchId: "b1" }, uncertain)).toBeUndefined();
    const { reason: _reason, ...waiting } = lane;
    expect(openEffectReason(waiting, { batchId: "b1" }, effect)).toBeUndefined();
    const published = { ...effect, outcome: { outcome: "success" as const, at: AT } };
    expect(openEffectReason(lane, { batchId: "b1" }, published)).toBeUndefined();
  });

  it("says who settled an effect: the person, or a last read of GitHub", () => {
    const base = { bindingId: "fbd_1", effectId: "push-1", kind: "push" as const };
    expect(stopReport({ ...base, settledBy: "person", outcome: "failed", reason: "settled-by-person" })).toBe(
      "Stopped. Orrery will not send this push again.",
    );
    expect(stopReport({ ...base, settledBy: "read", outcome: "success" })).toBe(
      "Orrery found this push on GitHub, so it is recorded as published.",
    );
    expect(stopReport({ ...base, settledBy: "read", outcome: "failed", reason: "head-moved" })).toBe(
      "Orrery settled this push first: pull request head moved (head-moved).",
    );
  });

  it("says the source's drops and saturation only when there are some", () => {
    const source = { state: "healthy" as const, dropped: 0, saturatedPrs: 0 };
    expect(sourceCountsText(source)).toBeUndefined();
    expect(sourceCountsText({ ...source, dropped: 1, saturatedPrs: 2 })).toBe(
      `1${NBSP}review from accounts not enrolled · 2${NBSP}pull requests over a scan bound`,
    );
  });

  it("names a dispatch only by what its receipt holds", () => {
    const batch = { dispatch: undefined } as unknown as TriggerBatchView;
    expect(dispatchText(batch)).toBe("Not dispatched");
    expect(dispatchText({ ...batch, dispatch: { createdAt: AT } })).toBe("Admission intent recorded");
    expect(dispatchText({ ...batch, dispatch: { createdAt: AT, operationId: "op_1" } })).toBe(
      "Admission sent, answer not recorded yet",
    );
    expect(dispatchText({ ...batch, dispatch: { createdAt: AT, operationId: "op_1", runId: "run_1" } })).toBe(
      "Run admitted",
    );
  });

  it("never says an effect is done before it has an outcome", () => {
    const effect: TriggerEffectView = { effectId: "fef_1", kind: "push", runId: "run_1", createdAt: AT };
    expect(effectText(effect)).toBe("Push: not decided yet");
    expect(effectText({ ...effect, outcome: { outcome: "success", at: AT } })).toBe("Push: published");
    expect(
      effectText({ ...effect, kind: "comment", outcome: { outcome: "uncertain", reason: "effect-uncertain", at: AT } }),
    ).toBe("Comment: outcome unknown, publication outcome unknown (effect-uncertain)");
  });

  it("offers pause on an enabled binding, resume on a paused one, and nothing the daemon refuses", () => {
    expect(pauseAction({ state: "enabled" })).toBe("pause");
    expect(pauseAction({ state: "disabled" })).toBe("resume");
    // A suspension waits on its remediation, whatever the reason: the daemon refuses both (#1994).
    expect(pauseAction({ state: "suspended" })).toBeUndefined();
    expect(pauseAction({ state: "enrolling" })).toBeUndefined();
  });

  it("picks the lanes that ask for a person, and a lane's run only from its active batch's receipt", () => {
    const lanes = attentionLanes(detail);
    expect(lanes.map((lane) => lane.prNumber)).toEqual([41]);
    // A publishing lane asks for a person only when the daemon says why an effect is open (#2152).
    const publishing = { ...detail.laneViews[0]!, state: "publishing" as const, reason: undefined };
    const open = { ...publishing, prNumber: 50, reason: "effect-uncertain" };
    expect(
      attentionLanes({ ...detail, laneViews: [open, { ...publishing, prNumber: 49 }] }).map((l) => l.prNumber),
    ).toEqual([50]);
    expect(activeRunId(lanes[0]!)).toBe("run-gate");
    expect(activeRunId({ ...lanes[0]!, activeBatchId: undefined })).toBeUndefined();
    const unreceipted = lanes[0]!.batches.map((batch) => ({ ...batch, dispatch: { createdAt: AT } }));
    expect(activeRunId({ ...lanes[0]!, batches: unreceipted })).toBeUndefined();
  });

  it("says how to clear a suspension the way the daemon would take it", () => {
    expect(suspendedHint({ state: "suspended", reason: "profile-changed" })).toMatch(/enroll --update/);
    expect(suspendedHint({ state: "suspended", reason: "principal-revoked" })).toMatch(
      /cannot be resumed from the app/,
    );
  });
});
