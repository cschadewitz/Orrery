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
});
