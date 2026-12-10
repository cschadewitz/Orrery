/**
 * What the Triggers view says (#1852): reason codes as words with the code kept, an unknown code
 * as sent, lanes that ask for a person first, and pause or resume only where the daemon would
 * take it.
 */
import { describe, expect, it } from "vitest";
import {
  attentionText,
  bindingStateText,
  laneCountsText,
  pauseAction,
  reasonText,
  sourceCountsText,
  triggersSupport,
} from "../src/runs/triggers/trigger-model.js";
import { NBSP } from "../src/ui/index.js";

describe("the trigger model", () => {
  it("offers the view only with both reads, and pause only with setEnabled too", () => {
    expect(triggersSupport(["triggers.list"])).toEqual({ read: false, manage: false });
    expect(triggersSupport(["triggers.list", "triggers.get"])).toEqual({ read: true, manage: false });
    expect(triggersSupport(["triggers.setEnabled"])).toEqual({ read: false, manage: false });
    expect(triggersSupport(["triggers.list", "triggers.get", "triggers.setEnabled"])).toEqual({
      read: true,
      manage: true,
    });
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

  it("says the source's drops and saturation only when there are some", () => {
    const source = { state: "healthy" as const, dropped: 0, saturatedPrs: 0 };
    expect(sourceCountsText(source)).toBeUndefined();
    expect(sourceCountsText({ ...source, dropped: 1, saturatedPrs: 2 })).toBe(
      `1${NBSP}review from accounts not enrolled · 2${NBSP}pull requests over a scan bound`,
    );
  });

  it("offers pause on an enabled binding, resume on a paused or suspended one, and nothing the daemon refuses", () => {
    expect(pauseAction({ state: "enabled" })).toBe("pause");
    expect(pauseAction({ state: "disabled", reason: "binding-disabled" })).toBe("resume");
    expect(pauseAction({ state: "suspended", reason: "principal-revoked" })).toBe("resume");
    expect(pauseAction({ state: "suspended", reason: "profile-changed" })).toBeUndefined();
    expect(pauseAction({ state: "suspended", reason: "profile-unsupported" })).toBeUndefined();
    expect(pauseAction({ state: "enrolling" })).toBeUndefined();
  });
});
