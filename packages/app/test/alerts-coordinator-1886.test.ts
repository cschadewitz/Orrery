/**
 * Coordinator actions in the notification policy (#1886): a window in the background is told
 * once per action, when the action arrives; a window in front is not told at all, because the
 * card is already on screen. Driven through the Electron-free module, as `alerts.test.ts` is.
 */
import { describe, expect, it } from "vitest";
import type { AlertItem } from "../src/bridge.js";
import { createAlerts, type AlertNotification, type AlertsPort } from "../src/main/alerts.js";
import { DEFAULT_PREFERENCES } from "../src/preferences/schema.js";

const AT = "2026-12-10T09:00:00.000Z";

function action(id: string): AlertItem {
  return {
    id: `coordinator-action:${id}`,
    tier: "action",
    title: "The coordinator is waiting for your approval",
    body: "Start a workflow",
    coordinator: { threadId: "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB", actionId: id },
    since: AT,
  };
}

function port(focused: boolean): {
  port: AlertsPort;
  shown: AlertNotification[];
  dismissed: string[];
  badges: number[];
} {
  const shown: AlertNotification[] = [];
  const dismissed: string[] = [];
  const badges: number[] = [];
  return {
    shown,
    dismissed,
    badges,
    port: {
      show: (n) => shown.push(n),
      dismiss: (tier) => dismissed.push(tier),
      badge: (n) => badges.push(n),
      isFocused: () => focused,
      focusAttention: () => {
        throw new Error("an action never takes focus");
      },
    },
  };
}

describe("coordinator actions", () => {
  it("notify a window in the background once per action, and never again for the same one", () => {
    const p = port(false);
    const alerts = createAlerts(p.port, () => DEFAULT_PREFERENCES.alerts);
    alerts.update({ waiting: 1, items: [action("act_1")] });
    expect(p.shown).toHaveLength(1);
    expect(p.shown[0]).toMatchObject({
      tier: "action",
      count: 1,
      title: "The coordinator is waiting for your approval",
    });
    // The same action stated again is not a second notification.
    alerts.update({ waiting: 1, items: [action("act_1")] });
    expect(p.shown).toHaveLength(1);
    // A second action is its own notification, coalesced onto the tier's one live notification.
    alerts.update({ waiting: 2, items: [action("act_1"), action("act_2")] });
    expect(p.shown).toHaveLength(2);
    expect(p.shown[1]).toMatchObject({ tier: "action", count: 2, title: "2 coordinator actions waiting" });
    expect(p.badges.at(-1)).toBe(2);
    // Both decided: the notification goes with them.
    alerts.update({ waiting: 0, items: [] });
    expect(p.dismissed).toEqual(["action"]);
    // One that left while focus moved and came back is not notified twice.
    alerts.update({ waiting: 1, items: [action("act_1")] });
    expect(p.shown).toHaveLength(2);
  });

  it("do not notify a window in front of the person, whatever the tier preferences say", () => {
    const p = port(true);
    const alerts = createAlerts(p.port, () => ({ ...DEFAULT_PREFERENCES.alerts, gate: true, failure: true }));
    alerts.update({ waiting: 1, items: [action("act_1")] });
    expect(p.shown).toHaveLength(0);
    expect(p.badges).toEqual([1]);
  });
});
