/** The `coordinator:` config section (#1881): defaults, bounds, and the agent it names. */
import { expect, it } from "vitest";
import { OrreryConfigSchema, parseOrreryConfig } from "@orrery/core";

const agents = [{ id: "coord", command: "x" }];

it("fills its defaults and is absent unless written", () => {
  expect(parseOrreryConfig({ agents }).coordinator).toBeUndefined();
  expect(parseOrreryConfig({ agents, coordinator: { agent: "coord" } }).coordinator).toEqual({
    agent: "coord",
    maxLiveSessions: 1,
    idleCloseMinutes: 10,
    summaryAfterChars: 24_000,
    retentionDays: 30,
    actionExpiryMinutes: 1440,
    approvals: { read: "allow", message: "ask", mutate: "ask", run: "ask" },
    linkedDaemons: [],
    mandates: { maxActions: 20, maxHours: 24 },
  });
});

it("takes linked daemons from remotes[], each once (#1898)", () => {
  const remotes = [{ id: "box", destination: "me@box" }];
  const issues = (linkedDaemons: unknown) =>
    OrreryConfigSchema.safeParse({ agents, remotes, coordinator: { linkedDaemons } }).error?.issues.map((i) =>
      i.path.join("."),
    ) ?? [];
  expect(
    parseOrreryConfig({ agents, remotes, coordinator: { linkedDaemons: ["box"] } }).coordinator?.linkedDaemons,
  ).toEqual(["box"]);
  expect(issues(["gone"])).toEqual(["coordinator.linkedDaemons.0"]);
  expect(issues(["box", "box"])).toEqual(["coordinator.linkedDaemons.1"]);
  expect(issues(["Not An Id"])).toContain("coordinator.linkedDaemons.0");
});

it("refuses an agent not in agents[], an unknown key, and an approval that allows a change", () => {
  const issues = (coordinator: unknown) =>
    OrreryConfigSchema.safeParse({ agents, coordinator }).error?.issues.map((i) => i.path.join(".")) ?? [];
  expect(issues({ agent: "missing" })).toEqual(["coordinator.agent"]);
  expect(issues({ agnet: "coord" })).toEqual(["coordinator"]);
  expect(issues({ approvals: { run: "allow" } })).toEqual(["coordinator.approvals.run"]);
  expect(issues({ maxLiveSessions: 0 })).toEqual(["coordinator.maxLiveSessions"]);
  // An action waits a day by default and at most a week (#1885).
  expect(issues({ actionExpiryMinutes: 7 * 24 * 60 + 1 })).toEqual(["coordinator.actionExpiryMinutes"]);
  expect(issues({ actionExpiryMinutes: 0 })).toEqual(["coordinator.actionExpiryMinutes"]);
  // Mandates (#1894): 20 actions and a day by default; 0 actions turns them off; at most a week.
  expect(issues({ mandates: { maxActions: 0, maxHours: 1 } })).toEqual([]);
  expect(issues({ mandates: { maxActions: 201 } })).toEqual(["coordinator.mandates.maxActions"]);
  expect(issues({ mandates: { maxHours: 7 * 24 + 1 } })).toEqual(["coordinator.mandates.maxHours"]);
  expect(issues({ mandates: { maxHours: 0 } })).toEqual(["coordinator.mandates.maxHours"]);
  expect(issues({ mandates: { standing: true } })).toEqual(["coordinator.mandates"]);
  // The turn limit of a one-off workflow (#2445): unset unless written, and never "no limit".
  expect(issues({ oneOffMaxTurns: 50 })).toEqual([]);
  expect(issues({ oneOffMaxTurns: 0 })).toEqual(["coordinator.oneOffMaxTurns"]);
  expect(issues({ oneOffMaxTurns: 1001 })).toEqual(["coordinator.oneOffMaxTurns"]);
});
