/**
 * #2009: the page's event stream reader (`src/event-reader.ts`) agrees with the contract's
 * `dashboardEventDecoder()` and `parseDashboardInvalidated`: on every params fixture in
 * `fixtures/dashboard-v1/invalidations.json`, on params with members the contract does not name,
 * on the bounds, and on the stream's text cut anywhere, with comments, other event names, bad JSON
 * and events past the length the contract reads.
 */
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  DASHBOARD_EVENT_LENGTH,
  DASHBOARD_INVALIDATED,
  dashboardEventDecoder,
  parseDashboardInvalidated,
} from "@orrery/protocol";
import { eventReader, readInvalidated } from "../src/event-reader.js";

const dir = join(dirname(fileURLToPath(import.meta.url)), "../../protocol/fixtures/dashboard-v1");
const FIXTURES = JSON.parse(readFileSync(join(dir, "invalidations.json"), "utf8")) as {
  id: string;
  params: unknown;
  decode: "accept" | "reject";
}[];

const event = (params: unknown, name = DASHBOARD_INVALIDATED) => `event: ${name}\ndata: ${JSON.stringify(params)}\n\n`;
const runs = { collection: "runs", runId: "synthetic-run-running", seq: 3, reason: "changed" };

/** Both readers on the same text, pushed in the same pieces. */
function both(pieces: readonly string[]) {
  const page = eventReader();
  const contract = dashboardEventDecoder();
  return { page: pieces.flatMap((p) => page.push(p)), contract: pieces.flatMap((p) => contract.push(p)) };
}

describe("readInvalidated", () => {
  it("has fixtures that both accept and refuse", () => {
    expect(FIXTURES.some((f) => f.decode === "accept")).toBe(true);
    expect(FIXTURES.some((f) => f.decode === "reject")).toBe(true);
  });

  it.each(FIXTURES.map((f) => [f.id, f] as const))("agrees with the contract on %s", (_id, fixture) => {
    const contract = parseDashboardInvalidated(fixture.params);
    expect(contract.ok, "the fixture says").toBe(fixture.decode === "accept");
    expect(readInvalidated(fixture.params)).toEqual(contract.ok ? contract.value : undefined);
  });

  it("keeps only the members the contract names", () => {
    const smuggled = { ...runs, title: "Synthetic title", status: "failed", message: "synthetic", event: { x: 1 } };
    const contract = parseDashboardInvalidated(smuggled);
    expect(readInvalidated(smuggled)).toEqual(contract.ok && contract.value);
    expect(readInvalidated(smuggled)).toEqual(runs);
  });

  it("refuses what the contract refuses, member by member", () => {
    const wrong: unknown[] = [
      null,
      [],
      "runs",
      { collection: "runs" },
      { collection: "nothing", reason: "changed" },
      { collection: "runs", reason: "CHANGED" },
      { collection: "runs", runId: "", reason: "changed" },
      { collection: "runs", runId: "x".repeat(513), reason: "changed" },
      { collection: "runs", runId: 3, reason: "changed" },
      { collection: "runs", runId: "r", seq: -1, reason: "changed" },
      { collection: "runs", runId: "r", seq: 1.5, reason: "changed" },
      { collection: "runs", runId: "r", seq: "3", reason: "changed" },
      { collection: "runs", seq: 3, reason: "changed" },
      { collection: "overview", runId: "r", reason: "changed" },
      { collection: "session", reason: "changed" },
      { collection: "runs", reason: "overflow" },
      { collection: "fleet", daemon: "", reason: "changed" },
      { collection: "runs", reason: "changed", seq: null },
      { collection: "runs", reason: "changed", extra: Number.POSITIVE_INFINITY },
    ];
    let deep: unknown = "x";
    for (let i = 0; i < 40; i += 1) deep = { nested: deep };
    wrong.push({ collection: "runs", reason: "changed", extra: deep });
    for (const value of wrong) {
      expect(parseDashboardInvalidated(value).ok, JSON.stringify(value)).toBe(false);
      expect(readInvalidated(value), JSON.stringify(value)).toBeUndefined();
    }
  });
});

describe("eventReader", () => {
  it("reads each fixture as the contract's decoder does", () => {
    for (const fixture of FIXTURES) {
      const { page, contract } = both([event(fixture.params)]);
      expect(page, fixture.id).toEqual(contract);
    }
  });

  it("reads events cut anywhere, in order, and answers nothing for a comment", () => {
    const text = `: open\n\n${event(runs)}: hb\n\n${event({ collection: "overview", reason: "changed" })}`;
    const whole = both([text]);
    expect(whole.page).toEqual(whole.contract);
    expect(whole.page).toHaveLength(2);
    for (let cut = 1; cut < text.length; cut += 1)
      expect(both([text.slice(0, cut), text.slice(cut)]).page, String(cut)).toEqual(whole.contract);
    expect(both([...text]).page).toEqual(whole.contract);
    expect(both([text.replaceAll("\n", "\r\n")]).page).toEqual(whole.contract);
    expect(both([": hb\n\n: hb\n\n"]).page).toEqual([]);
  });

  it("says unreadable where the contract does: another name, no name, bad JSON", () => {
    for (const text of [
      event(runs, "run.changed"),
      `data: ${JSON.stringify(runs)}\n\n`,
      `event: ${DASHBOARD_INVALIDATED}\ndata: {not json\n\n`,
      `${event(runs, "other")}${event(runs)}`,
    ]) {
      const { page, contract } = both([text]);
      expect(page, text).toEqual(contract);
    }
  });

  it("skips an event longer than the contract reads, as the contract does", () => {
    const long = `event: ${DASHBOARD_INVALIDATED}\ndata: "${"x".repeat(3 * DASHBOARD_EVENT_LENGTH)}`;
    const pieces: string[] = [];
    for (let at = 0; at < long.length; at += 1000) pieces.push(long.slice(at, at + 1000));
    pieces.push(`"\n\n${event(runs)}`);
    const { page, contract } = both(pieces);
    expect(page).toEqual(contract);
    expect(page).toEqual([{ kind: "unreadable" }, { kind: "invalidated", params: runs }]);
    const whole = both([`${long}"\n\n${event(runs)}`]);
    expect(whole.page).toEqual(whole.contract);
  });
});
