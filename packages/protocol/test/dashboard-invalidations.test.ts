/**
 * The dashboard's invalidation contract (#2007, protocol 2.152): `dashboard.watch` and the
 * `dashboard.invalidated` notification. Every fixture decodes or is refused as it says, and the
 * notification is held to names and ids: it has no member a title, a status, text or a count
 * could travel in.
 */
import { readFile } from "node:fs/promises";
import { describe, expect, it } from "vitest";
import { z } from "zod";
import {
  DASHBOARD_COLLECTIONS,
  DASHBOARD_ERROR_CODES,
  DASHBOARD_EVENT_LENGTH,
  DASHBOARD_EVENT_STREAMS_PER_SESSION,
  DASHBOARD_EVENTS_HEARTBEAT_MS,
  DASHBOARD_EVENTS_PATH,
  dashboardEventDecoder,
  DASHBOARD_INVALIDATED,
  DASHBOARD_INVALIDATION_INTERVAL_MS,
  DASHBOARD_INVALIDATION_REASONS,
  DASHBOARD_METHODS,
  DASHBOARD_RUN_COLLECTIONS,
  DASHBOARD_WATCH_LIMITED,
  DASHBOARD_WATCH_METHOD,
  DashboardInvalidatedParamsSchema,
  DashboardWatchLimitDetailsSchema,
  DashboardWatchParamsSchema,
  DashboardWatchResultSchema,
  DISCOVERY_ADDED_AFTER_2_36,
  DISPLAY_STATUSES,
  NOTIFICATION_METHODS,
  NOTIFICATION_PARAMS,
  parseDashboardInvalidated,
  parseNotification,
  PROJECTION_ID_LENGTH,
  PROJECTION_INVALIDATION_INTERVAL_MS,
  PROTOCOL_VERSION,
  SubscribeParamsSchema,
  type ProjectionRejectReason,
} from "../src/index.js";

interface Case {
  id: string;
  params: unknown;
  decode: "accept" | "reject";
  /** What an accepted case decodes to, when that is not `params` itself. */
  kept?: unknown;
  reason?: ProjectionRejectReason;
  path?: string;
  expectation: string;
}

const cases: Case[] = JSON.parse(
  await readFile(new URL("../fixtures/dashboard-v1/invalidations.json", import.meta.url), "utf8"),
);
const accepted = cases.filter((entry) => entry.decode === "accept");
const rejected = cases.filter((entry) => entry.decode === "reject");

describe("dashboard invalidations: the contract", () => {
  it("is protocol 2.152: one socket method and one notification, neither a packet read", () => {
    expect(PROTOCOL_VERSION.minor).toBeGreaterThanOrEqual(152);
    expect(DASHBOARD_WATCH_METHOD).toBe("dashboard.watch");
    expect(DASHBOARD_INVALIDATED).toBe("dashboard.invalidated");
    // The packet reads are what a browser's allowlist is a subset of. The watch is not one.
    expect(DASHBOARD_METHODS as readonly string[]).not.toContain(DASHBOARD_WATCH_METHOD);
    expect(NOTIFICATION_METHODS).toContain(DASHBOARD_INVALIDATED);
    expect(NOTIFICATION_PARAMS[DASHBOARD_INVALIDATED]).toBe(DashboardInvalidatedParamsSchema);
    expect(DISCOVERY_ADDED_AFTER_2_36).toContain(DASHBOARD_WATCH_METHOD);
  });

  it("names the six collections, which of them narrow to a run, and the fixed reasons", () => {
    expect([...DASHBOARD_COLLECTIONS]).toEqual(["overview", "runs", "attention", "agents", "fleet", "session"]);
    expect([...DASHBOARD_RUN_COLLECTIONS]).toEqual(["runs", "attention"]);
    expect([...DASHBOARD_INVALIDATION_REASONS]).toEqual(["changed", "grant-changed", "overflow"]);
    expect(DASHBOARD_INVALIDATION_INTERVAL_MS).toBe(1000);
    expect(DASHBOARD_INVALIDATION_INTERVAL_MS).toBe(PROJECTION_INVALIDATION_INTERVAL_MS);
  });

  it("takes no params, and answers which collections are announced and how often", () => {
    expect(DashboardWatchParamsSchema.parse({})).toEqual({});
    for (const params of [{ runId: "r" }, { collections: ["runs"] }, { since: 1 }])
      expect(DashboardWatchParamsSchema.safeParse(params).success).toBe(false);
    const result = { collections: ["overview", "runs", "attention", "agents", "session"], intervalMs: 1000 };
    expect(DashboardWatchResultSchema.parse(result)).toEqual(result);
    expect(DashboardWatchResultSchema.safeParse({ ...result, collections: ["artifacts"] }).success).toBe(false);
    expect(DashboardWatchResultSchema.safeParse({ ...result, intervalMs: 0 }).success).toBe(false);
  });

  it("names the refusal to start one more watch", () => {
    expect(DASHBOARD_ERROR_CODES).toContain(DASHBOARD_WATCH_LIMITED);
    for (const limit of ["session", "credential", "daemon"])
      expect(DashboardWatchLimitDetailsSchema.parse({ retryable: true, limit })).toEqual({ retryable: true, limit });
    expect(DashboardWatchLimitDetailsSchema.safeParse({ retryable: false, limit: "daemon" }).success).toBe(false);
    expect(DashboardWatchLimitDetailsSchema.safeParse({ retryable: true, limit: 16 }).success).toBe(false);
  });
});

describe("dashboard.invalidated: names and ids only", () => {
  /** The members of the params schema, read off the schema itself. */
  const shape = (DashboardInvalidatedParamsSchema as unknown as { shape: Record<string, z.ZodType> }).shape;

  it("has exactly these members: a collection, a run, a member daemon, a position and a reason", () => {
    expect(Object.keys(shape).sort()).toEqual(["collection", "daemon", "reason", "runId", "seq"]);
  });

  it("has no member free text fits in: two closed words, two bounded ids and one whole number", () => {
    // The two words are closed lists.
    expect(shape.collection!.safeParse("runs").success).toBe(true);
    expect(shape.collection!.safeParse("Synthetic title").success).toBe(false);
    expect(shape.reason!.safeParse("changed").success).toBe(true);
    for (const text of ["synthetic text", "", "CHANGED", ...DISPLAY_STATUSES])
      expect(shape.reason!.safeParse(text).success, text).toBe(false);
    // The two ids are ids: bounded, and never a number or an object.
    for (const member of ["runId", "daemon"]) {
      expect(shape[member]!.safeParse("x".repeat(PROJECTION_ID_LENGTH)).success).toBe(true);
      for (const wrong of ["", "x".repeat(PROJECTION_ID_LENGTH + 1), 3, { id: "x" }, null])
        expect(shape[member]!.safeParse(wrong).success, `${member} ${JSON.stringify(wrong)}`).toBe(false);
    }
    // The position is a run's own event position: a whole number, never text.
    for (const wrong of ["3", 1.5, -1, Number.MAX_SAFE_INTEGER + 2, null])
      expect(shape.seq!.safeParse(wrong).success, String(wrong)).toBe(false);
  });

  it("drops a title, a status, text, a count, a time and a subscription id from what it decodes", () => {
    const smuggled = {
      collection: "runs",
      runId: "synthetic-run-running",
      seq: 3,
      reason: "changed",
      title: "Synthetic title",
      status: "failed",
      text: "synthetic text",
      message: "synthetic error text",
      count: 9,
      total: 12,
      waiting: 2,
      at: "2026-12-01T00:00:00.000Z",
      subscriptionId: "sub-1",
      event: { type: "run.failed", payload: { error: { message: "synthetic error text" } } },
    };
    const decoded = parseDashboardInvalidated(smuggled);
    expect(decoded).toEqual({
      ok: true,
      value: { collection: "runs", runId: "synthetic-run-running", seq: 3, reason: "changed" },
    });
    expect(JSON.stringify(decoded)).not.toMatch(/Synthetic|synthetic text|failed|sub-1|2026/);
  });

  it.each(accepted.map((entry) => [entry.id, entry] as const))("decodes %s", (_id, entry) => {
    expect(parseDashboardInvalidated(entry.params)).toEqual({ ok: true, value: entry.kept ?? entry.params });
    // The same notification through the envelope a client routes by method name.
    expect(parseNotification({ method: DASHBOARD_INVALIDATED, params: entry.params })).toEqual({
      method: DASHBOARD_INVALIDATED,
      params: entry.kept ?? entry.params,
    });
  });

  it.each(rejected.map((entry) => [entry.id, entry] as const))(
    "refuses %s, with a reason and no text",
    (_id, entry) => {
      const decoded = parseDashboardInvalidated(entry.params);
      expect(decoded).toEqual({
        ok: false,
        reason: entry.reason,
        ...(entry.path === undefined ? {} : { path: entry.path }),
      });
      expect(parseNotification({ method: DASHBOARD_INVALIDATED, params: entry.params })).toBeUndefined();
    },
  );

  it("covers every collection and every reason in the fixtures", () => {
    const seen = accepted.map((entry) => entry.params as { collection: string; reason: string });
    expect(new Set(seen.map((params) => params.collection))).toEqual(new Set(DASHBOARD_COLLECTIONS));
    expect(new Set(seen.map((params) => params.reason))).toEqual(new Set(DASHBOARD_INVALIDATION_REASONS));
  });

  it("refuses params that are too deep or too large before it reads them", () => {
    let deep: unknown = "x";
    for (let i = 0; i < 40; i += 1) deep = { nested: deep };
    expect(parseDashboardInvalidated({ collection: "runs", reason: "changed", extra: deep })).toEqual({
      ok: false,
      reason: "too-deep",
    });
  });

  it("is a method a subscription may name and never produces", () => {
    // Accepted, so a client that lists every method it knows is not refused; nothing is sent for it.
    expect(SubscribeParamsSchema.safeParse({ methods: [DASHBOARD_INVALIDATED] }).success).toBe(true);
  });
});

describe("the event stream a browser session reads", () => {
  const event = (params: unknown, name = DASHBOARD_INVALIDATED) =>
    `event: ${name}\ndata: ${JSON.stringify(params)}\n\n`;
  const runs = { collection: "runs", runId: "synthetic-run-running", seq: 3, reason: "changed" };

  it("is a route beside the session routes, not a method", () => {
    expect(DASHBOARD_EVENTS_PATH).toBe("/dashboard/api/events");
    expect(DASHBOARD_EVENTS_HEARTBEAT_MS).toBe(15_000);
    expect(DASHBOARD_EVENT_STREAMS_PER_SESSION).toBe(4);
    expect(DASHBOARD_METHODS as readonly string[]).not.toContain(DASHBOARD_EVENTS_PATH);
  });

  it("reads each fixture as the event the daemon writes for it", () => {
    for (const entry of accepted)
      expect(dashboardEventDecoder().push(event(entry.params)), entry.id).toEqual([
        { kind: "invalidated", params: entry.kept ?? entry.params },
      ]);
    for (const entry of rejected)
      expect(dashboardEventDecoder().push(event(entry.params)), entry.id).toEqual([{ kind: "unreadable" }]);
  });

  it("reads events cut anywhere, in order, and answers nothing for a comment", () => {
    const text = `: open\n\n${event(runs)}: hb\n\n${event({ collection: "overview", reason: "changed" })}`;
    const whole = dashboardEventDecoder().push(text);
    expect(whole).toEqual([
      { kind: "invalidated", params: runs },
      { kind: "invalidated", params: { collection: "overview", reason: "changed" } },
    ]);
    for (let cut = 1; cut < text.length; cut += 1) {
      const decoder = dashboardEventDecoder();
      expect([...decoder.push(text.slice(0, cut)), ...decoder.push(text.slice(cut))], String(cut)).toEqual(whole);
    }
    const byChar = dashboardEventDecoder();
    expect([...text].flatMap((char) => byChar.push(char))).toEqual(whole);
    expect(dashboardEventDecoder().push(text.replaceAll("\n", "\r\n"))).toEqual(whole);
    expect(dashboardEventDecoder().push(": hb\n\n: hb\n\n")).toEqual([]);
  });

  it("says unreadable for an event of another name, for data that is not JSON, and for nothing else", () => {
    expect(dashboardEventDecoder().push(event(runs, "run.changed"))).toEqual([{ kind: "unreadable" }]);
    expect(dashboardEventDecoder().push(`data: ${JSON.stringify(runs)}\n\n`)).toEqual([{ kind: "unreadable" }]);
    expect(dashboardEventDecoder().push(`event: ${DASHBOARD_INVALIDATED}\ndata: {not json\n\n`)).toEqual([
      { kind: "unreadable" },
    ]);
    // One unreadable event does not cost the next one.
    const decoder = dashboardEventDecoder();
    expect(decoder.push(`${event(runs, "other")}${event(runs)}`)).toEqual([
      { kind: "unreadable" },
      { kind: "invalidated", params: runs },
    ]);
  });

  it("does not hold an event longer than it reads: it says unreadable once and skips to the next", () => {
    const decoder = dashboardEventDecoder();
    const long = `event: ${DASHBOARD_INVALIDATED}\ndata: "${"x".repeat(3 * DASHBOARD_EVENT_LENGTH)}`;
    const out = [];
    for (let at = 0; at < long.length; at += 1000) out.push(...decoder.push(long.slice(at, at + 1000)));
    expect(out).toEqual([{ kind: "unreadable" }]);
    expect(decoder.push(`"\n\n${event(runs)}`)).toEqual([{ kind: "invalidated", params: runs }]);
    // A whole event past the bound in one piece is refused the same way.
    expect(dashboardEventDecoder().push(`${long}"\n\n${event(runs)}`)).toEqual([
      { kind: "unreadable" },
      { kind: "invalidated", params: runs },
    ]);
  });
});
