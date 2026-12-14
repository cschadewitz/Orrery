/**
 * Coordinator notifications in the notification policy (#1895, protocol 2.91): what the coordinator
 * sent with `notify_user` tells a window in the background once, in the app's words, and never a
 * window in front of the person; it asks nothing, so the badge is the count the renderer states.
 */
import { describe, expect, it } from "vitest";
import type { AlertItem } from "../src/bridge.js";
import { createAlerts, type AlertNotification, type AlertsPort } from "../src/main/alerts.js";
import { DEFAULT_PREFERENCES } from "../src/preferences/schema.js";

const AT = "2026-12-10T09:00:00.000Z";
const THREAD = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";

function notice(seq: number): AlertItem {
  return {
    id: `coordinator-notice:${THREAD}:${seq}`,
    tier: "notice",
    title: "The coordinator sent you a notification",
    body: "In Nightly builds",
    coordinator: { threadId: THREAD },
    since: AT,
  };
}

function port(focused: boolean) {
  const shown: AlertNotification[] = [];
  const dismissed: string[] = [];
  const badges: number[] = [];
  const port: AlertsPort = {
    show: (n) => shown.push(n),
    dismiss: (tier) => dismissed.push(tier),
    badge: (n) => badges.push(n),
    isFocused: () => focused,
    focusAttention: () => {
      throw new Error("a notification never takes focus");
    },
  };
  return { port, shown, dismissed, badges };
}

describe("coordinator notifications", () => {
  it("tell a window in the background once each, coalesced, and go when they are seen", () => {
    const p = port(false);
    const alerts = createAlerts(p.port, () => DEFAULT_PREFERENCES.alerts);
    alerts.update({ waiting: 0, items: [notice(4)] });
    expect(p.shown).toEqual([
      expect.objectContaining({
        tier: "notice",
        count: 1,
        title: "The coordinator sent you a notification",
        body: "In Nightly builds",
      }),
    ]);
    alerts.update({ waiting: 0, items: [notice(4)] });
    expect(p.shown).toHaveLength(1);
    alerts.update({ waiting: 0, items: [notice(4), notice(9)] });
    expect(p.shown[1]).toMatchObject({
      count: 2,
      title: "2 notifications from the coordinator",
      body: "In Nightly builds",
    });
    // It asks nothing: the badge is the renderer's waiting count, never a recount.
    expect(p.badges.at(-1)).toBe(0);
    alerts.update({ waiting: 0, items: [] });
    expect(p.dismissed).toEqual(["notice"]);
  });

  it("never notify a window in front of the person", () => {
    const p = port(true);
    const alerts = createAlerts(p.port, () => ({ ...DEFAULT_PREFERENCES.alerts, gate: true, failure: true }));
    alerts.update({ waiting: 0, items: [notice(4)] });
    expect(p.shown).toHaveLength(0);
  });
});
